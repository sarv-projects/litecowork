import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ConversationAgentBindingOption, ConversationAgentProfileOption } from "./conversation-agent-selection";
import {
  ConversationTaskPromotionCache,
  isKnownNoWriteTaskError,
  taskPromotionKey,
  taskPromotionLeads,
  type PinnedConversationResourceRef,
  type TaskPromotionDraft,
  type TaskPromotionRequest,
  type TaskPromotionSource,
} from "./task-promotion";

const taskPromotionRequests = new ConversationTaskPromotionCache();

type ConversationTaskCreateResult = {
  taskId: string;
  workspaceId: string;
  conversationId: string | null;
  sourceMessageRefs: string[];
  currentSpecRevision: number;
  status: string;
  objective: string;
  inputRefs: Array<{ workspaceId: string; resourceId: string; revisionId: string }>;
};

export function ConversationTaskPromotionDialog({
  workspaceId,
  workspaceName,
  operatorReady,
  source,
  preferredLeadId,
  bindings,
  profiles,
  onClose,
  onSaved,
}: {
  workspaceId: string;
  workspaceName: string;
  operatorReady: boolean;
  source: TaskPromotionSource;
  preferredLeadId: string | null;
  bindings: readonly ConversationAgentBindingOption[];
  profiles: readonly ConversationAgentProfileOption[];
  onClose: () => void;
  onSaved: (taskId: string) => void;
}) {
  const key = taskPromotionKey(workspaceId, source);
  const existing = taskPromotionRequests.get(key);
  const leads = taskPromotionLeads(workspaceId, bindings, profiles);
  const [objective, setObjective] = useState(existing?.objective ?? source.objective);
  const [leadAgentBindingId, setLeadAgentBindingId] = useState(
    existing?.preferredLeadAgentBindingId
      ?? (preferredLeadId && leads.some(lead => lead.agentBindingId === preferredLeadId)
        ? preferredLeadId
        : leads[0]?.agentBindingId ?? ""),
  );
  const [selectedInputs, setSelectedInputs] = useState<PinnedConversationResourceRef[]>(() =>
    existing ? existing.inputRefs.map(reference => ({ ...reference })) : [...source.pinnedInputs],
  );
  const [pending, setPending] = useState<TaskPromotionRequest | null>(existing);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const dialog = useRef<HTMLDialogElement | null>(null);
  const objectiveInput = useRef<HTMLTextAreaElement | null>(null);
  const canEdit = pending === null;
  const objectiveWithinLimit = new TextEncoder().encode(objective.trim()).byteLength <= 32 * 1024;

  useEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (!element.open) element.showModal();
    objectiveInput.current?.focus();
    return () => { if (element.open) element.close(); };
  }, []);

  const save = async () => {
    if (saving || !operatorReady || !leadAgentBindingId) return;
    const draft: TaskPromotionDraft = {
      workspaceId,
      source,
      objective: objective.trim(),
      leadAgentBindingId,
      inputRefs: selectedInputs,
    };
    const request = taskPromotionRequests.create(key, draft, () => crypto.randomUUID());
    setPending(request);
    setSaving(true);
    setError(null);
    try {
      const result = await invoke<ConversationTaskCreateResult>("create_task", {
        workspaceId: request.workspaceId,
        conversationId: request.conversationId,
        sourceMessageRefs: [...request.sourceMessageRefs],
        objective: request.objective,
        preferredLeadAgentBindingId: request.preferredLeadAgentBindingId,
        coworkerId: null,
        expectedCoworkerVersion: null,
        inputRefs: request.inputRefs.map(reference => ({
          workspaceId: reference.workspace_id,
          resourceId: reference.resource_id,
          revisionId: reference.revision_id,
        })),
        requestId: request.requestId,
      });
      const expectedInputs = request.inputRefs.map(reference => ({
        workspaceId: reference.workspace_id,
        resourceId: reference.resource_id,
        revisionId: reference.revision_id,
      }));
      if (
        result.workspaceId !== request.workspaceId
        || result.conversationId !== request.conversationId
        || JSON.stringify(result.sourceMessageRefs) !== JSON.stringify(request.sourceMessageRefs)
        || result.currentSpecRevision !== 1
        || result.status !== "READY"
        || result.objective !== request.objective
        || JSON.stringify(result.inputRefs) !== JSON.stringify(expectedInputs)
      ) {
        throw new Error("The saved Task did not match this Conversation promotion. Retry the same save to reconcile it.");
      }
      taskPromotionRequests.clear(key, request.requestId);
      onSaved(result.taskId);
    } catch (failure) {
      const message = typeof failure === "string"
        ? failure
        : failure instanceof Error ? failure.message : "The Task save outcome is uncertain. Retry the exact same save.";
      if (isKnownNoWriteTaskError(message)) {
        taskPromotionRequests.clear(key, request.requestId);
        setPending(null);
        setError(`${message} No Task was saved. Keep the draft and choose an available lead.`);
      } else {
        setPending(request);
        setError("The save outcome is uncertain. Retry this exact save to reconcile it; its objective, lead, inputs, and request identity are locked until then.");
      }
    } finally {
      setSaving(false);
    }
  };

  const toggleInput = (reference: TaskPromotionSource["pinnedInputs"][number]) => {
    if (!canEdit) return;
    const isSelected = selectedInputs.some(
      item =>
        item.workspace_id === reference.workspace_id
        && item.resource_id === reference.resource_id
        && item.revision_id === reference.revision_id,
    );
    setSelectedInputs(current =>
      isSelected
        ? current.filter(
          item =>
            !(item.workspace_id === reference.workspace_id
              && item.resource_id === reference.resource_id
              && item.revision_id === reference.revision_id),
        )
        : [...current, reference],
    );
  };

  return (
    <dialog
      className="task-promotion-dialog"
      ref={dialog}
      aria-labelledby="task-promotion-title"
      onCancel={event => {
        if (pending) event.preventDefault();
        else onClose();
      }}
    >
      <form className="task-promotion-form" onSubmit={event => { event.preventDefault(); void save(); }}>
        <header className="task-promotion-heading">
          <div><p className="eyebrow">CREATE TASK</p><h2 id="task-promotion-title">Continue this reply as a Task</h2></div>
          {!pending && <button type="button" className="quiet-button" onClick={onClose} aria-label="Close Task promotion">Close</button>}
        </header>
        <p className="task-promotion-workspace">Workspace: <strong>{workspaceName}</strong></p>
        <label className="task-promotion-field">Task objective
          <textarea ref={objectiveInput} value={objective} onChange={event => setObjective(event.target.value)} disabled={!canEdit || saving} maxLength={32_768} rows={4} />
        </label>
        {!objectiveWithinLimit && <p className="task-promotion-error" role="alert">The Task objective must be 32 KiB or smaller.</p>}
        <label className="task-promotion-field">Lead agent
          <select value={leadAgentBindingId} onChange={event => setLeadAgentBindingId(event.target.value)} disabled={!canEdit || saving}>
            <option value="">Choose an enabled lead agent</option>
            {leads.map(lead => <option key={lead.agentBindingId} value={lead.agentBindingId}>{lead.label}</option>)}
          </select>
        </label>
        <fieldset className="task-promotion-inputs" disabled={!canEdit || saving}>
          <legend>Source inputs</legend>
          {source.pinnedInputs.length === 0 && <p>No exact pinned inputs were attached to the source prompt.</p>}
          {source.pinnedInputs.map(reference => (
            <label key={`${reference.resource_id}:${reference.revision_id}`}>
              <input
                type="checkbox"
                checked={selectedInputs.some(item => item.resource_id === reference.resource_id && item.revision_id === reference.revision_id)}
                onChange={() => toggleInput(reference)}
              />
              <span>{reference.resource_id} · pinned revision</span>
            </label>
          ))}
          {source.unresolvedInputs.map(reference => (
            <p className="task-promotion-unresolved" key={`${reference.resource_id}:unresolved`}>
              {reference.resource_id} · revision unavailable; not included
            </p>
          ))}
        </fieldset>
        {error && <p className={pending ? "task-promotion-uncertain" : "task-promotion-error"} role={pending ? "status" : "alert"}>{error}</p>}
        <footer className="task-promotion-actions">
          {!pending && <button type="button" className="quiet-button" onClick={onClose} disabled={saving}>Cancel</button>}
          <button type="submit" className="primary-button" disabled={saving || !operatorReady || !objective.trim() || !objectiveWithinLimit || !leadAgentBindingId}>
            {saving ? "Saving…" : pending ? "Retry same save" : "Create Task"}
          </button>
        </footer>
      </form>
    </dialog>
  );
}
