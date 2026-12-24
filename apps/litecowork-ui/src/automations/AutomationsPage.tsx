import { useEffect, useRef, useState } from "react";
import type { Automation, AutomationApi, AutomationHealth, AutomationOccurrence, AutomationRevision, AutomationStatus, MaterializedAutomationTask, MaterializedAutomationTestTask, Routine, RoutineRevision } from "./automation-api";
import { routineInputFields, type ResourceOption } from "../routines/routine-inputs";
import { AutomationEditor } from "./AutomationEditor";
import { AutomationInputFields } from "./AutomationInputFields";
import { automationSetupSteps, unsupportedAutomationTriggerKinds } from "./automation-setup";
import { AUTOMATION_STARTERS, getAutomationStarter, type AutomationStarterId, type AutomationTemplateFlow } from "./automation-starters";
import "./automations-page.css";

type Props = { api: AutomationApi; workspaceId: string; resources: ResourceOption[]; resourcesNextCursor: string | null; resourcesPageBusy: boolean; onLoadMoreResources: () => Promise<void>; onOpenTask?: (taskId: string) => void; templateFlow?: AutomationTemplateFlow | null; onStartTemplate?: (starterId: AutomationStarterId) => void; onResumeTemplateRoutine?: () => void; onCompleteTemplateFlow?: () => void };
type PendingRequest = { signature: string; id: string };
type PendingRun = PendingRequest & { key: string; workspaceId: string; triggerId: string; automation: Automation; revision: AutomationRevision; inputs: Record<string, unknown> };
const MAX_PENDING_RUNS = 32;
const TEST_TRIGGER = "test-run:no-trigger";
const statusLabel: Record<AutomationStatus, string> = { ENABLED: "Enabled", PAUSED: "Paused", DISABLED: "Disabled" };

// Route-scoped React state is insufficient for an idempotent mutation: navigation can
// unmount this page after the daemon commits but before the response is observed. Keep
// only bounded envelopes for Manual runs and exact-revision test tasks in process memory.
// Never use localStorage/sessionStorage here; inputs may contain user text and ResourceRefs,
// but never Resource bytes.
const pendingManualRuns = new Map<string, PendingRun>();
const pendingRunListeners = new Set<() => void>();
function publishPendingRunChange(): void {
  for (const listener of pendingRunListeners) listener();
}
function subscribePendingRuns(listener: () => void): () => void {
  pendingRunListeners.add(listener);
  return () => pendingRunListeners.delete(listener);
}
function manualRunKey(workspaceId: string, automationId: string, revision: number, triggerId: string): string {
  return JSON.stringify([workspaceId, automationId, revision, triggerId]);
}
function pendingRunsForWorkspace(workspaceId: string): PendingRun[] {
  return [...pendingManualRuns.values()].filter(run => run.workspaceId === workspaceId);
}
function copyJsonRecord(value: Record<string, unknown>): Record<string, unknown> {
  return JSON.parse(JSON.stringify(value)) as Record<string, unknown>;
}
function manualTriggerId(revision: AutomationRevision): string | null {
  const manual = revision.triggers.filter(spec => {
    const definition = spec.trigger && typeof spec.trigger === "object" ? spec.trigger as Record<string, unknown> : null;
    return definition?.kind === "MANUAL";
  });
  const id = manual.length === 1 ? manual[0].trigger_id : null;
  return typeof id === "string" && id.length > 0 ? id : null;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : "The Automation request could not be completed.";
}
function dateText(value: string): string {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "Date unavailable" : date.toLocaleString();
}
function statusClass(status: AutomationStatus): string { return `automation-status automation-status-${status.toLowerCase()}`; }
function freshRequestId(): string {
  const randomUUID = globalThis.crypto?.randomUUID;
  if (!randomUUID) throw new Error("This desktop session cannot create secure request identities. Restart LiteCowork before running an Automation.");
  return randomUUID.call(globalThis.crypto);
}
function manualTriggerCount(revision: AutomationRevision | null): number {
  return revision?.triggers.filter(spec => {
    const definition = spec.trigger && typeof spec.trigger === "object" ? spec.trigger as Record<string, unknown> : null;
    return definition?.kind === "MANUAL";
  }).length ?? 0;
}
function triggerLabels(revision: AutomationRevision | null): string[] {
  return revision?.triggers.map(spec => {
    const definition = spec.trigger && typeof spec.trigger === "object" ? spec.trigger as Record<string, unknown> : null;
    return typeof definition?.kind === "string" ? definition.kind.replaceAll("_", " ") : "Unknown trigger";
  }) ?? [];
}

function unsupportedTriggerKinds(revision: AutomationRevision | null): string[] {
  const kinds = revision?.triggers.map(spec => {
    const definition = spec.trigger && typeof spec.trigger === "object" ? spec.trigger as Record<string, unknown> : null;
    return typeof definition?.kind === "string" ? definition.kind : "UNKNOWN";
  }) ?? [];
  return unsupportedAutomationTriggerKinds(kinds);
}
function driftLabel(state: AutomationHealth["drift_state"]): string {
  switch (state) {
    case "HEALTHY": return "Healthy";
    case "WARNING": return "Warning";
    case "DRIFTED": return "Drifted";
    default: return "Unknown";
  }
}
function successRateLabel(rate: number | null, sampleSize: number): string {
  if (rate === null) return sampleSize > 0 ? "Not enough runs yet" : "No terminal runs yet";
  return `${Math.round(rate * 100)}%`;
}
function occurrenceStatusLabel(status: AutomationOccurrence["status"]): string {
  switch (status) {
    case "PENDING": return "Pending";
    case "CLAIMED": return "Claimed";
    case "WAITING_DEPENDENCY": return "Waiting for a dependency";
    case "STARTED": return "Started";
    case "COMPLETED": return "Completed";
    case "SKIPPED": return "Skipped";
    default: return "Failed";
  }
}

/** This page manages definitions and explicit ManualTrigger Tasks; the daemon's local trigger host polls supported recurring schedules. */
export function AutomationsPage({ api, workspaceId, resources, resourcesNextCursor, resourcesPageBusy, onLoadMoreResources, onOpenTask, templateFlow, onStartTemplate, onResumeTemplateRoutine, onCompleteTemplateFlow }: Props) {
  const [items, setItems] = useState<Automation[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selected, setSelected] = useState<Automation | null>(null);
  const [selectedRevision, setSelectedRevision] = useState<AutomationRevision | null>(null);
  const [pinnedRoutine, setPinnedRoutine] = useState<Routine | null>(null);
  const [pinnedRoutineRevision, setPinnedRoutineRevision] = useState<RoutineRevision | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [detailLoading, setDetailLoading] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmDisable, setConfirmDisable] = useState(false);
  const [editorMode, setEditorMode] = useState<"create" | "revise" | null>(null);
  const [editRevision, setEditRevision] = useState<AutomationRevision | null>(null);
  const [templateGalleryOpen, setTemplateGalleryOpen] = useState(false);
  const [editorStarter, setEditorStarter] = useState<ReturnType<typeof getAutomationStarter>>(null);
  const [initialRoutineRef, setInitialRoutineRef] = useState<{ routineId: string; revision: number } | null>(null);
  const handledTemplateFlow = useRef<string | null>(null);
  const [revisionLoading, setRevisionLoading] = useState(false);
  const [revisionError, setRevisionError] = useState<string | null>(null);
  const [runInputs, setRunInputs] = useState<Record<string, unknown>>({});
  const [runResult, setRunResult] = useState<MaterializedAutomationTask | null>(null);
  const [testResult, setTestResult] = useState<MaterializedAutomationTestTask | null>(null);
  const [unresolvedRuns, setUnresolvedRuns] = useState<PendingRun[]>([]);
  const [health, setHealth] = useState<AutomationHealth | null>(null);
  const [healthError, setHealthError] = useState<string | null>(null);
  const [occurrences, setOccurrences] = useState<AutomationOccurrence[]>([]);
  const [occurrencesNextCursor, setOccurrencesNextCursor] = useState<string | null>(null);
  const [occurrencesLoadingMore, setOccurrencesLoadingMore] = useState(false);
  const [occurrencesError, setOccurrencesError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [detailReload, setDetailReload] = useState(0);
  const listGeneration = useRef(0);
  const detailGeneration = useRef(0);
  const requestIds = useRef(new Map<string, PendingRequest>());

  useEffect(() => {
    const controller = new AbortController();
    const generation = ++listGeneration.current;
    ++detailGeneration.current;
    setItems([]); setNextCursor(null); setSelectedId(null); setSelected(null); setSelectedRevision(null); setPinnedRoutine(null); setPinnedRoutineRevision(null); setRunInputs({}); setRunResult(null); setTestResult(null); setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
    setListError(null); setDetailError(null); setActionError(null); setMessage(null); setConfirmDisable(false);
    setLoading(Boolean(workspaceId));
    if (!workspaceId) { setLoading(false); return () => controller.abort(); }
    void api.list(undefined, controller.signal).then(page => {
      if (controller.signal.aborted || generation !== listGeneration.current) return;
      if (page.items.some(item => item.workspace_id !== workspaceId)) throw new Error("Automation list belongs to another Workspace.");
      setItems(page.items);
      setNextCursor(page.next_cursor);
      setSelectedId(page.items[0]?.automation_id ?? null);
    }).catch(error => {
      if (!controller.signal.aborted && generation === listGeneration.current) setListError(errorText(error));
    }).finally(() => {
      if (!controller.signal.aborted && generation === listGeneration.current) setLoading(false);
    });
    return () => controller.abort();
  }, [api, workspaceId, reload]);

  useEffect(() => {
    if (!selectedId) { setSelected(null); setSelectedRevision(null); setPinnedRoutine(null); setPinnedRoutineRevision(null); setHealth(null); setHealthError(null); setOccurrences([]); setOccurrencesNextCursor(null); setOccurrencesLoadingMore(false); setOccurrencesError(null); setDetailLoading(false); return; }
    const controller = new AbortController();
    const generation = ++detailGeneration.current;
    setSelected(null); setSelectedRevision(null); setPinnedRoutine(null); setPinnedRoutineRevision(null); setRunInputs({}); setRunResult(null); setTestResult(null); setDetailError(null); setConfirmDisable(false); setDetailLoading(true);
    setHealth(null); setHealthError(null); setOccurrences([]); setOccurrencesNextCursor(null); setOccurrencesLoadingMore(false); setOccurrencesError(null);
    void (async () => {
      const found = await api.get(selectedId, controller.signal);
      if (found.automation_id !== selectedId || found.workspace_id !== workspaceId) throw new Error("Automation detail identity or Workspace does not match the selection.");
      const revision = await api.getCurrentRevision(found, controller.signal);
      if (revision.automation_id !== found.automation_id || revision.revision !== found.current_revision) throw new Error("The current immutable Automation revision could not be verified.");
      const routine = await api.getRoutine(revision.routine_id, controller.signal);
      if (routine.workspace_id !== workspaceId || routine.routine_id !== revision.routine_id) throw new Error("Pinned Routine belongs to a different Workspace.");
      const routineRevision = await api.getRoutineRevision(revision.routine_id, revision.routine_revision, controller.signal);
      if (routineRevision.routine_id !== revision.routine_id || routineRevision.revision !== revision.routine_revision) throw new Error("The exact pinned Routine revision could not be verified.");
      if (controller.signal.aborted || generation !== detailGeneration.current) return;
      setSelected(found); setSelectedRevision(revision); setPinnedRoutine(routine); setPinnedRoutineRevision(routineRevision);
      setItems(current => current.map(item => item.automation_id === found.automation_id ? found : item));
    })().catch(error => {
      if (!controller.signal.aborted && generation === detailGeneration.current) setDetailError(errorText(error));
    }).finally(() => {
      if (!controller.signal.aborted && generation === detailGeneration.current) setDetailLoading(false);
    });
    // The health projection and the run history are separate reads. A failing
    // projection never hides the saved definition, and it never claims a state
    // that was not read.
    void api.getHealth(selectedId, controller.signal).then(projection => {
      if (controller.signal.aborted || generation !== detailGeneration.current) return;
      if (projection.automation_id !== selectedId) throw new Error("The health projection belongs to a different definition.");
      setHealth(projection);
    }).catch(error => {
      if (!controller.signal.aborted && generation === detailGeneration.current) setHealthError(errorText(error));
    });
    void api.listOccurrences(selectedId, undefined, controller.signal).then(page => {
      if (controller.signal.aborted || generation !== detailGeneration.current) return;
      setOccurrences(page.items);
      setOccurrencesNextCursor(page.next_cursor);
    }).catch(error => {
      if (!controller.signal.aborted && generation === detailGeneration.current) setOccurrencesError(errorText(error));
    });
    return () => controller.abort();
  }, [api, selectedId, workspaceId, detailReload]);

  const loadMoreOccurrences = async () => {
    if (!selectedId || !occurrencesNextCursor || occurrencesLoadingMore) return;
    const generation = detailGeneration.current;
    setOccurrencesLoadingMore(true); setOccurrencesError(null);
    try {
      const page = await api.listOccurrences(selectedId, occurrencesNextCursor);
      if (generation !== detailGeneration.current) return;
      setOccurrences(current => {
        const known = new Set(current.map(item => item.occurrence_id));
        return [...current, ...page.items.filter(item => !known.has(item.occurrence_id))];
      });
      setOccurrencesNextCursor(page.next_cursor);
    } catch (error) {
      if (generation === detailGeneration.current) setOccurrencesError(errorText(error));
    } finally {
      if (generation === detailGeneration.current) setOccurrencesLoadingMore(false);
    }
  };

  const loadMore = async () => {
    if (!nextCursor || loadingMore) return;
    const generation = listGeneration.current;
    setLoadingMore(true); setListError(null);
    try {
      const page = await api.list(nextCursor);
      if (generation !== listGeneration.current) return;
      if (page.items.some(item => item.workspace_id !== workspaceId)) throw new Error("Automation page belongs to another Workspace.");
      setItems(current => {
        const known = new Set(current.map(item => item.automation_id));
        return [...current, ...page.items.filter(item => !known.has(item.automation_id))];
      });
      setNextCursor(page.next_cursor);
    } catch (error) {
      if (generation === listGeneration.current) setListError(errorText(error));
    } finally {
      if (generation === listGeneration.current) setLoadingMore(false);
    }
  };

  const transition = async (action: "pause" | "resume" | "disable") => {
    if (!selected || selected.workspace_id !== workspaceId || busy) return;
    const signature = JSON.stringify([workspaceId, selected.automation_id, selected.version, action]);
    let pending = requestIds.current.get(signature);
    if (!pending) {
      const randomUUID = globalThis.crypto?.randomUUID;
      if (!randomUUID) { setActionError("This desktop session cannot create secure request identities. Restart LiteCowork before changing an Automation."); return; }
      pending = { signature, id: randomUUID.call(globalThis.crypto) };
      requestIds.current.set(signature, pending);
    }
    setBusy(true); setActionError(null); setMessage(null); setConfirmDisable(false);
    try {
      const updated = action === "pause"
        ? await api.pause(selected.automation_id, selected.version, pending.id)
        : action === "resume"
          ? await api.resume(selected.automation_id, selected.version, pending.id)
          : await api.disable(selected.automation_id, selected.version, pending.id);
      requestIds.current.delete(signature);
      setSelected(updated);
      setItems(current => current.map(item => item.automation_id === updated.automation_id ? updated : item));
      setMessage(action === "pause"
        ? "Automation paused. Scheduled Task admissions are stopped after this change; existing Tasks are unchanged."
        : action === "resume"
          ? "Automation resumed. Any overdue schedule slots follow the configured misfire policy at the next host poll; this may create READY Tasks. The resume action itself creates no Task."
          : "Automation disabled. Existing history is retained.");
    } catch (error) {
      setActionError(errorText(error));
    } finally { setBusy(false); }
  };

  const startRevision = async () => {
    if (!selected || selected.status !== "PAUSED" || revisionLoading) return;
    setRevisionLoading(true); setRevisionError(null); setEditorMode(null); setEditRevision(null);
    try {
      const revision = await api.getCurrentRevision(selected);
      if (revision.automation_id !== selected.automation_id || revision.revision !== selected.current_revision) throw new Error("The fetched Automation revision is not the current head.");
      setEditRevision(revision); setEditorMode("revise");
    } catch (problem) { setRevisionError(errorText(problem)); }
    finally { setRevisionLoading(false); }
  };

  const runWithRequest = async (pending: PendingRun) => {
    if (pending.workspaceId !== workspaceId || pending.automation.workspace_id !== workspaceId) {
      setActionError("This pending Run belongs to a different Workspace. Switch to its original Workspace to resolve it."); return;
    }
    setBusy(true); setActionError(null); setMessage(null); setRunResult(null); setTestResult(null);
    try {
      if (pending.triggerId === TEST_TRIGGER) {
        const task = await api.testRun(pending.automation, pending.revision, pending.inputs, pending.id);
        pendingManualRuns.delete(pending.key);
        publishPendingRunChange();
        setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
        setTestResult(task);
        setMessage(`Test Task ${task.task_id} is READY. No occurrence or cursor was created; planning and agent execution have not started.`);
      } else {
        const task = await api.run(pending.automation, pending.revision, pending.inputs, pending.id);
        pendingManualRuns.delete(pending.key);
        publishPendingRunChange();
        setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
        setRunResult(task);
        setMessage(`Saved Task ${task.task_id} is READY. Planning and agent execution have not started.`);
      }
    } catch (error) {
      setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
      setActionError(errorText(error));
    } finally { setBusy(false); }
  };

  const buildRunInputs = (): Record<string, unknown> | null => {
    if (!pinnedRoutineRevision) return null;
    const contract = routineInputFields(pinnedRoutineRevision);
    if (contract.blockedReason) { setActionError(contract.blockedReason); return null; }
    const inputs: Record<string, unknown> = {};
    for (const field of contract.fields) {
      const value = runInputs[field.name] ?? (field.kind === "TEXT" ? "" : null);
      if (field.kind === "RESOURCE_REF") {
        if (value === null) {
          if (field.required) { setActionError(`${field.label} is required.`); return null; }
          continue;
        }
        if (!value || typeof value !== "object" || Array.isArray(value)) { setActionError(`${field.label} must be selected from this Workspace's Resources.`); return null; }
        const ref = value as Record<string, unknown>;
        if (Object.keys(ref).sort().join(",") !== "resource_id,revision_id,workspace_id"
          || ref.workspace_id !== workspaceId || typeof ref.resource_id !== "string" || !ref.resource_id
          || typeof ref.revision_id !== "string" || !ref.revision_id) { setActionError(`${field.label} selection is stale or belongs to another Workspace. Select it again from this Workspace's Resource catalog.`); return null; }
        inputs[field.name] = { workspace_id: workspaceId, resource_id: ref.resource_id, revision_id: ref.revision_id };
        continue;
      }
      const text = typeof value === "string" ? value : "";
      if (field.enumValues && text.length > 0 && !field.enumValues.includes(text)) { setActionError(`${field.label} must be one of the listed choices.`); return null; }
      const characters = Array.from(text).length;
      const bytes = new TextEncoder().encode(text).byteLength;
      if (field.required && text.trim().length === 0) { setActionError(`${field.label} is required.`); return null; }
      if (characters > field.maxLength || characters < field.minLength) {
        setActionError(`${field.label} must be ${field.minLength ? `${field.minLength}–` : "at most "}${field.maxLength} characters.`); return null;
      }
      if (bytes > field.maxBytes) { setActionError(`${field.label} exceeds its ${field.maxBytes}-byte UTF-8 limit.`); return null; }
      if (text.length > 0) inputs[field.name] = text;
    }
    return inputs;
  };

  const startRun = async (triggerId: string, key: string) => {
    if (!selected || !selectedRevision || !pinnedRoutine || busy) return;
    setActionError(null); setMessage(null); setRunResult(null); setTestResult(null);
    if (selected.status === "DISABLED") { setActionError("Disabled Automations cannot create new Tasks."); return; }
    if (pinnedRoutine.status !== "ACTIVE") { setActionError("The pinned Routine is archived. Restore or revise the definition before creating a Task."); return; }
    const inputs = buildRunInputs();
    if (!inputs) return;
    const signature = JSON.stringify([workspaceId, selected.automation_id, selected.version, selectedRevision.revision, triggerId, inputs]);
    const priorForAutomation = pendingRunsForWorkspace(workspaceId).find(run => run.automation.automation_id === selected.automation_id);
    if (priorForAutomation && priorForAutomation.key !== key) {
      setActionError("A run request for this Automation still has an unknown outcome. Resolve its original request before creating another Task."); return;
    }
    const stored = pendingManualRuns.get(key);
    if (stored && stored.signature !== signature) {
      setActionError("This action has an unresolved request with different inputs. Retry its exact request or explicitly discard its retry record before creating another Task."); return;
    }
    let pending = stored;
    if (!pending) {
      if (pendingManualRuns.size >= MAX_PENDING_RUNS) {
        setActionError("The in-memory unresolved Run limit is full. Resolve or explicitly discard a pending request before starting another."); return;
      }
      try { pending = { key, signature, id: freshRequestId(), workspaceId, triggerId, automation: selected, revision: selectedRevision, inputs: copyJsonRecord(inputs) }; }
      catch (error) { setActionError(errorText(error)); return; }
      pendingManualRuns.set(key, pending);
      publishPendingRunChange();
      setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
    }
    await runWithRequest(pending);
  };

  const runNow = async () => {
    if (!selected || !selectedRevision || busy) return;
    if (manualTriggerCount(selectedRevision) !== 1) { setActionError("This definition must contain exactly one Manual trigger to create a Task here."); return; }
    const triggerId = manualTriggerId(selectedRevision);
    if (!triggerId) { setActionError("The Manual trigger identity is unavailable. Reload the saved Automation before running it."); return; }
    await startRun(triggerId, manualRunKey(workspaceId, selected.automation_id, selectedRevision.revision, triggerId));
  };

  const testNow = async () => {
    if (!selected || !selectedRevision || busy) return;
    await startRun(TEST_TRIGGER, manualRunKey(workspaceId, selected.automation_id, selectedRevision.revision, TEST_TRIGGER));
  };

  const discardUnresolvedRun = (pending: PendingRun) => {
    if (busy || pending.workspaceId !== workspaceId) return;
    pendingManualRuns.delete(pending.key);
    publishPendingRunChange();
    setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
    setActionError(null);
  };

  const selectedPendingRuns = selected
    ? unresolvedRuns.filter(run => run.automation.automation_id === selected.automation_id)
    : [];

  useEffect(() => {
    const refresh = () => setUnresolvedRuns(pendingRunsForWorkspace(workspaceId));
    const unsubscribe = subscribePendingRuns(refresh);
    refresh();
    return unsubscribe;
  }, [workspaceId]);

  useEffect(() => {
    const flow = templateFlow;
    if (!flow || flow.workspaceId !== workspaceId || !flow.routineId || !flow.routineRevision) {
      handledTemplateFlow.current = null;
      return;
    }
    const key = `${flow.workspaceId}:${flow.starterId}:${flow.routineId}:${flow.routineRevision}`;
    if (handledTemplateFlow.current === key) return;
    const starter = getAutomationStarter(flow.starterId);
    if (!starter) { onCompleteTemplateFlow?.(); return; }
    handledTemplateFlow.current = key;
    setEditorStarter(starter);
    setInitialRoutineRef({ routineId: flow.routineId, revision: flow.routineRevision });
    setEditRevision(null);
    setEditorMode("create");
  }, [templateFlow, workspaceId, onCompleteTemplateFlow]);

  const showTemplateGallery = templateGalleryOpen || items.length === 0;

  return (
    <div className="page-content automations-content">
      <header className="automations-heading">
        <div><div className="eyebrow">WORKSPACE RESPONSIBILITIES</div><h1>Automations</h1><p>Save a Routine definition for later triggers, or create one Task manually from a Manual-trigger definition.</p></div>
        <div className="automation-heading-actions"><button className="quiet-button" type="button" aria-expanded={showTemplateGallery} aria-controls="automation-starter-gallery" onClick={() => setTemplateGalleryOpen(value => !value)}>{showTemplateGallery ? "Hide templates" : "Browse templates"}</button><button className="primary-button" type="button" onClick={() => { setEditorStarter(null); setInitialRoutineRef(null); setEditorMode("create"); setEditRevision(null); }} disabled={loading || !workspaceId || Boolean(templateFlow)}>New Automation</button><button className="quiet-button" type="button" onClick={() => setReload(value => value + 1)} disabled={loading || loadingMore}>Refresh</button></div>
      </header>

      <section className="automation-capability-note" role="note" aria-label="Automation execution status">
        <strong>Recurring schedules are polled by the local trigger host.</strong>
        <span>An Enabled schedule is checked while this Runtime holds the trigger-host binding. A due occurrence may create an ordinary READY Task; it does not start planning or agent execution. Paused or disabled definitions, revoked bindings, and unavailable Runtimes remain visible in occurrence history.</span>
        <span>A Manual trigger can create one ordinary READY Task. This does not start planning or an agent; review the Task in Work.</span>
      </section>

      {showTemplateGallery && <section className="automation-template-gallery" id="automation-starter-gallery" aria-labelledby="automation-starter-heading">
        <div className="automation-template-gallery-heading"><div><div className="eyebrow">START WITH A REVIEWABLE DRAFT</div><h2 id="automation-starter-heading">Templates</h2><p>Choose a Coding or Cowork workflow. Each starts as an editable Routine; the schedule is saved separately and stays paused.</p></div></div>
        <div className="automation-template-grid">{AUTOMATION_STARTERS.map(starter => <article className={`automation-template-card automation-template-${starter.category.toLowerCase()}`} key={starter.id}>
          <div className="automation-template-card-top"><div className="automation-template-art" aria-hidden="true">{starter.category === "CODING" ? "⌘" : "✦"}</div><span className="automation-template-category">{starter.categoryLabel}</span></div>
          <h3>{starter.title}</h3><p className="automation-template-summary">{starter.summary}</p>
          <details className="automation-template-details"><summary>Review requirements and result</summary><strong>Before saving</strong><ul>{starter.requirements.map(item => <li key={item}>{item}</li>)}</ul><strong>Expected result</strong><p>{starter.expectedOutput}</p></details>
          <button className="quiet-button" type="button" disabled={!workspaceId || Boolean(templateFlow)} onClick={() => onStartTemplate?.(starter.id)}>Create Routine draft <span aria-hidden="true">→</span></button>
        </article>)}</div>
      </section>}

      {templateFlow?.workspaceId === workspaceId && templateFlow.routineId && templateFlow.routineRevision && <section className="automation-template-progress" aria-label="Automation template setup">
        <div><strong>{getAutomationStarter(templateFlow.starterId)?.title ?? "Template setup"} · Routine revision {templateFlow.routineRevision}</strong><p>This exact saved Routine revision is pinned in the editor below. The new Automation will remain paused.</p></div>
        <button className="text-button" type="button" onClick={onResumeTemplateRoutine}>Review Routine</button>
      </section>}

      {unresolvedRuns.map(pending => <section className="automation-run-retry" role="alert" key={pending.key}>
        <div><strong>{pending.automation.name} · revision {pending.revision.revision} has an unknown {pending.triggerId === TEST_TRIGGER ? "test " : ""}Run outcome.</strong><span>The exact request is held in this desktop process. Retry it to recover its receipt before creating another Task.</span></div>
        <button className="quiet-button" type="button" disabled={busy || pending.workspaceId !== workspaceId} onClick={() => void runWithRequest(pending)}>{busy ? "Checking…" : "Retry exact request"}</button>
        <button className="text-button" type="button" disabled={busy || pending.workspaceId !== workspaceId} onClick={() => discardUnresolvedRun(pending)}>Discard retry record</button>
        <small>Discarding may allow a duplicate Task if the original request committed.</small>
      </section>)}

      {editorMode && <AutomationEditor key={`${workspaceId}:${editorMode}:${editRevision?.automation_id ?? "new"}:${editorStarter?.id ?? "manual"}:${initialRoutineRef?.revision ?? "current"}`} api={api} workspaceId={workspaceId}
        existing={editorMode === "revise" && selected && editRevision ? { automation: selected, revision: editRevision } : undefined}
        starter={editorStarter}
        initialRoutineRef={initialRoutineRef}
        onCancel={() => { setEditorMode(null); setEditRevision(null); setEditorStarter(null); setInitialRoutineRef(null); if (editorStarter) onCompleteTemplateFlow?.(); }}
        onSaved={(updated, action) => {
          setEditorMode(null); setEditRevision(null); setSelected(updated); setSelectedId(updated.automation_id);
          if (editorStarter) { setEditorStarter(null); setInitialRoutineRef(null); onCompleteTemplateFlow?.(); }
          setItems(current => action === "created" ? [updated, ...current.filter(item => item.automation_id !== updated.automation_id)] : current.map(item => item.automation_id === updated.automation_id ? updated : item));
          setDetailReload(value => value + 1);
          setMessage(action === "created" ? "Automation saved paused. Recurring schedule hosting is off." : "New Automation revision saved; the definition remains paused.");
        }} />}

      {!workspaceId ? <section className="automation-empty"><h2>Select a Workspace</h2><p>Choose a Workspace to view its saved Automation definitions.</p></section> : loading ? (
        <section className="automation-empty" aria-live="polite"><span className="automation-spinner" aria-hidden="true" /><p>Loading saved definitions…</p></section>
      ) : listError ? (
        <section className="automation-empty automation-error" role="alert"><h2>Automations could not be loaded</h2><p>{listError}</p><button className="text-button" type="button" onClick={() => setReload(value => value + 1)}>Try again</button></section>
      ) : items.length === 0 ? (
        <section className="automation-empty"><div className="automation-empty-icon" aria-hidden="true">◷</div><h2>No saved Automations</h2><p>Choose a Coding or Cowork template to draft a Routine, or create one manually in Routines. Nothing is scheduled or running now.</p></section>
      ) : (
        <div className="automation-layout">
          <section className="automation-list" aria-label="Saved Automation definitions">
            <div className="automation-list-header"><h2>Definitions</h2><span>{items.length}{nextCursor ? "+" : ""}</span></div>
            <ul>{items.map(item => (
              <li key={item.automation_id}>
                <button type="button" className={`automation-row${selectedId === item.automation_id ? " selected" : ""}`} onClick={() => { setEditorMode(null); setEditRevision(null); setSelectedId(item.automation_id); }} aria-current={selectedId === item.automation_id ? "true" : undefined}>
                  <span className="automation-row-main"><strong>{item.name}</strong><small>Revision {item.current_revision}</small></span>
                  <span className={statusClass(item.status)}>{statusLabel[item.status]}</span>
                </button>
              </li>
            ))}</ul>
            {nextCursor && <button className="quiet-button automation-more" type="button" onClick={() => void loadMore()} disabled={loadingMore}>{loadingMore ? "Loading…" : "Load more"}</button>}
          </section>

          <section className="automation-detail" aria-label="Selected Automation">
            {detailLoading ? <p role="status">Loading current Automation state…</p> : detailError ? <div className="automation-inline-error" role="alert"><p>{detailError}</p><button type="button" className="text-button" onClick={() => setDetailReload(value => value + 1)}>Reload current state</button></div> : selected ? <>
              <div className="automation-detail-top"><div><div className="eyebrow">SAVED DEFINITION</div><h2>{selected.name}</h2></div><span className={statusClass(selected.status)}>{statusLabel[selected.status]}</span></div>
              <dl className="automation-facts">
                <div><dt>Current revision</dt><dd>{selected.current_revision}</dd></div>
                <div><dt>Updated</dt><dd>{dateText(selected.updated_at)}</dd></div>
                <div><dt>Record version</dt><dd>{selected.version}</dd></div>
              </dl>
              {selectedRevision && <p className="automation-state-note">Triggers in this revision: {triggerLabels(selectedRevision).join(" · ") || "None"}.</p>}
              {selectedRevision && unsupportedTriggerKinds(selectedRevision).length > 0 && <p className="automation-state-warning" role="note">This revision contains unsupported trigger types ({unsupportedTriggerKinds(selectedRevision).map(kind => kind.replaceAll("_", " ")).join(", ")}). Keep it unchanged, or revise it to a Manual or recurring schedule trigger before enabling.</p>}
              {selected.status === "ENABLED" && <p className="automation-state-warning">Stored status is Enabled. The local host polls its schedule while this Runtime holds the binding. Due occurrences create READY Tasks; planning and agent execution are separate. A Manual Run remains an explicit one-shot action.</p>}
              {selected.status === "PAUSED" && <p className="automation-state-note">Paused definition. Recurring schedule hosting is off.</p>}
              {selected.status === "DISABLED" && <p className="automation-state-note">Disabled permanently. The definition remains available for history.</p>}
              {selectedRevision && <section className="automation-setup" aria-labelledby="automation-setup-heading">
                <h3 id="automation-setup-heading">Setup progress</h3>
                <ol>
                  {automationSetupSteps({
                    status: selected.status,
                    hasDefinition: Boolean(selectedRevision && pinnedRoutineRevision),
                    hasTestTask: testResult?.automation_id === selected.automation_id,
                    routineActive: pinnedRoutine?.status === "ACTIVE",
                    hostReady: health?.host_ready ?? null,
                    triggerSupported: unsupportedTriggerKinds(selectedRevision).length === 0,
                  }).map(step => <li key={step.id} data-state={step.state}>
                    <strong>{step.label}</strong>
                    <span>{step.detail}</span>
                  </li>)}
                </ol>
              </section>}
              {selectedRevision && manualTriggerCount(selectedRevision) > 1 && <p className="automation-state-warning">Run unavailable: this revision has multiple Manual triggers. Revise it to keep one unambiguous Manual trigger.</p>}
              {detailError && <p className="automation-inline-error" role="alert">{detailError}</p>}
              {actionError && <p className="automation-inline-error" role="alert">{actionError}</p>}
              {revisionError && <p className="automation-inline-error" role="alert">{revisionError}</p>}
              {message && <p className="automation-inline-success" role="status">{message}</p>}
              {selectedRevision && pinnedRoutine && pinnedRoutineRevision && <section className="automation-run-form" aria-labelledby="automation-run-heading">
                <h3 id="automation-run-heading">Run this revision</h3>
                <p>Inputs are validated against Automation revision {selectedRevision.revision} and Routine revision {selectedRevision.routine_revision}. Manual Run creates an occurrence and Task; Create test Task creates one ordinary READY Task pinned to the exact revisions without an occurrence or cursor. Neither starts planning here.</p>
                <AutomationInputFields
                  fields={routineInputFields(pinnedRoutineRevision).fields}
                  values={runInputs}
                  onChange={(name, value) => setRunInputs(current => ({ ...current, [name]: value }))}
                  disabled={busy || selected.status === "DISABLED" || pinnedRoutine.status !== "ACTIVE" || Boolean(routineInputFields(pinnedRoutineRevision).blockedReason) || selectedPendingRuns.length > 0}
                  workspaceId={workspaceId}
                  resources={resources}
                  resourcesNextCursor={resourcesNextCursor}
                  resourcesPageBusy={resourcesPageBusy}
                  onLoadMoreResources={onLoadMoreResources}
                />
                {routineInputFields(pinnedRoutineRevision).blockedReason && <p className="automation-inline-error" role="note">Run unavailable: {routineInputFields(pinnedRoutineRevision).blockedReason}</p>}
                {pinnedRoutine.status !== "ACTIVE" && <p className="automation-inline-error" role="note">Run unavailable: the pinned Routine is archived.</p>}
                {selected.status === "DISABLED" && <p className="automation-inline-error" role="note">Run unavailable: this Automation is disabled.</p>}
                {manualTriggerCount(selectedRevision) > 1 && <p className="automation-state-warning">Manual Run unavailable: this revision has multiple Manual triggers. Revise it to keep one unambiguous Manual trigger. A test Task is still available.</p>}
                {manualTriggerCount(selectedRevision) === 0 && <p className="automation-state-note">This revision has no Manual trigger. Use Create test Task, or revise the definition to add a Manual trigger for a real occurrence.</p>}
                {runResult && runResult.automation_id === selected.automation_id && <div className="automation-run-result" role="status"><strong>Saved Task · READY</strong><span>{runResult.task_id} · Automation revision {runResult.automation_revision} · Routine revision {runResult.routine_revision}</span><p>Planning and agent execution have not started.</p>{onOpenTask && <button type="button" className="quiet-button" onClick={() => onOpenTask(runResult.task_id)}>Open Task in Work</button>}</div>}
                {testResult && testResult.automation_id === selected.automation_id && <div className="automation-run-result" role="status"><strong>Test Task · READY</strong><span>{testResult.task_id} · test run {testResult.test_run_id} · Automation revision {testResult.automation_revision} · Routine revision {testResult.routine_revision}</span><p>No occurrence or trigger cursor was created. Planning and agent execution have not started.</p>{onOpenTask && <button type="button" className="quiet-button" onClick={() => onOpenTask(testResult.task_id)}>Open Task in Work</button>}</div>}
                <div className="automation-run-actions">
                  {manualTriggerCount(selectedRevision) === 1 && <button type="button" className="primary-button" disabled={busy || selected.status === "DISABLED" || pinnedRoutine.status !== "ACTIVE" || Boolean(routineInputFields(pinnedRoutineRevision).blockedReason) || selectedPendingRuns.length > 0} onClick={() => void runNow()}>{busy ? "Saving Task…" : selectedPendingRuns.length > 0 ? "Resolve previous Run first" : "Run once"}</button>}
                  <button type="button" className="quiet-button" disabled={busy || selected.status === "DISABLED" || pinnedRoutine.status !== "ACTIVE" || Boolean(routineInputFields(pinnedRoutineRevision).blockedReason) || selectedPendingRuns.length > 0} onClick={() => void testNow()}>{busy ? "Saving Task…" : selectedPendingRuns.length > 0 ? "Resolve previous Run first" : "Create test Task"}</button>
                </div>
              </section>}
              {confirmDisable && <div className="automation-confirm" role="group" aria-label="Confirm permanent disable"><p>Disable this definition permanently? This keeps the record but cannot be undone from this screen.</p><button type="button" className="quiet-button" disabled={busy} onClick={() => setConfirmDisable(false)}>Keep it</button><button type="button" className="danger-button" disabled={busy} onClick={() => void transition("disable")}>{busy ? "Disabling…" : "Confirm disable"}</button></div>}
              {selected.status !== "DISABLED" && <div className="automation-actions">
                {selected.status === "PAUSED" && <button className="quiet-button" type="button" disabled={busy || revisionLoading} onClick={() => void startRevision()}>{revisionLoading ? "Loading pinned revision…" : "Edit definition"}</button>}
                {selected.status === "PAUSED" && <button className="quiet-button" type="button" disabled={busy || revisionLoading || unsupportedTriggerKinds(selectedRevision).length > 0} onClick={() => void transition("resume")}>{busy ? "Enabling…" : "Enable definition"}</button>}
                {selected.status === "ENABLED" && <button className="quiet-button" type="button" disabled={busy} onClick={() => void transition("pause")}>{busy ? "Pausing…" : "Pause definition"}</button>}
                {!confirmDisable && <button className="danger-button" type="button" disabled={busy} onClick={() => { setActionError(null); setConfirmDisable(true); }}>Disable permanently</button>}
              </div>}
              {selected.status === "ENABLED" && <p className="automation-policy-note">Pause this stored definition before revising it. Revising an enabled definition changes the pinned revision without resetting the logical trigger cursor.</p>}
              {healthError && <p className="automation-inline-error" role="alert">Health could not be read: {healthError}</p>}
              {health && <section className="automation-health" aria-labelledby="automation-health-heading">
                <h3 id="automation-health-heading">Health</h3>
                <dl className="automation-facts">
                  <div><dt>Trigger host</dt><dd>{health.host_ready ? "This Runtime hosts the schedule" : "Not hosted by this Runtime"}</dd></div>
                  <div><dt>Next occurrence</dt><dd>{health.next_occurrence_at ? dateText(health.next_occurrence_at) : "No future slot"}</dd></div>
                  <div><dt>Last observation</dt><dd>{health.last_occurrence_at ? dateText(health.last_occurrence_at) : "No observation yet"}</dd></div>
                  <div><dt>Nonterminal occurrences</dt><dd>{health.nonterminal_occurrences}</dd></div>
                  <div><dt>Routine success rate</dt><dd>{successRateLabel(health.routine_health.recent_success_rate, health.routine_health.sample_size)}</dd></div>
                  <div><dt>Drift</dt><dd>{driftLabel(health.drift_state)}</dd></div>
                </dl>
                {health.blockers.length > 0 && <ul className="automation-health-blockers">{health.blockers.map(blocker => <li key={blocker}>{blocker.replaceAll("_", " ")}</li>)}</ul>}
                {health.routine_health.sample_size < 3 && <p className="automation-state-note">Fewer than three terminal runs of Routine revision {health.routine_health.current_revision} exist. A percentage is not shown yet.</p>}
                {health.drift_state !== "HEALTHY" && health.drift_state !== "WARNING" && <p className="automation-state-note">Drift state {driftLabel(health.drift_state)}: the pinned revision has no fresh incompatibility observation. Repair requires a reviewed new revision.</p>}
              </section>}
              {occurrencesError && <p className="automation-inline-error" role="alert">Run history could not be read: {occurrencesError}</p>}
              <section className="automation-runs" aria-labelledby="automation-runs-heading">
                <h3 id="automation-runs-heading">Runs</h3>
                {occurrences.length === 0 ? <p className="automation-state-note">No occurrence has been recorded for this definition.</p> : <ul className="automation-run-list">{occurrences.map(occurrence => <li key={occurrence.occurrence_id}>
                  <span className="automation-run-status">{occurrenceStatusLabel(occurrence.status)}</span>
                  <span>{occurrence.scheduled_for ? dateText(occurrence.scheduled_for) : dateText(occurrence.created_at)}</span>
                  <small>{occurrence.task_id ? `Task ${occurrence.task_id}` : "No Task linked"}</small>
                </li>)}</ul>}
                {occurrencesNextCursor && <button type="button" className="quiet-button automation-load-more" disabled={occurrencesLoadingMore} onClick={() => void loadMoreOccurrences()}>{occurrencesLoadingMore ? "Loading runs…" : "Load more runs"}</button>}
                <p className="automation-state-note">A completed schedule is not evidence that its Tasks succeeded. Each run keeps its own Task outcome.</p>
              </section>
              <p className="automation-provenance">Created {dateText(selected.created_at)} · {selected.automation_id}</p>
            </> : <div className="automation-empty"><p>Select a definition to review its stored state.</p></div>}
          </section>
        </div>
      )}
      {listError && items.length > 0 && <p className="automation-inline-error" role="alert">{listError}</p>}
    </div>
  );
}
