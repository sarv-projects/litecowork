import { useCallback, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { WorkspaceListState } from "../workspaces/WorkspaceFirstRun";
import type { createCoworkerApi } from "../coworkers/coworker-api";
import {
  resourceRefKey,
  type HomeCoworkerSelection,
  type TaskDetailView,
} from "../tasks/task-view-types";
import {
  WorkspaceInstructionDraftCache,
  canApplyWorkspaceInstructionResponse,
  clearWorkspaceInstructionSave,
  getOrCreateWorkspaceInstructionSave,
  instructionSaveFailureKind,
  instructionSaveRefreshKind,
  workspaceInstructionByteLength,
  type PendingWorkspaceInstructionSave,
} from "../workspaces/workspace-instructions.ts";
import {
  clearWorkspacePolicyUpdateRequest,
  isWorkspacePolicyUpdateResponse,
  mergeWorkspacePolicyProjection,
  workspacePolicyRefreshOutcome,
  workspacePolicyUpdateRequest,
  type PendingWorkspacePolicyUpdate,
} from "../workspaces/workspace-policy.ts";
import {
  canAutoSelectCreatedWorkspace,
  nextWorkspaceCreateRequest,
  WorkspaceCreateGuard,
  WorkspaceListRequestFence,
  type PendingWorkspaceCreate,
} from "../workspaces/workspace-onboarding.ts";
import {
  classifyRenameFailure,
  nextRenameRequest,
  renameFailureMessage,
  validateWorkspaceName,
  type PendingRename,
} from "../settings/workspace-rename.ts";
import type { Page } from "./navigation-registry";
import type {
  PendingTaskSave,
  ResourceView,
  RuntimeStatus,
  TaskInputSelection,
  WorkspaceInstructionView,
  WorkspaceView,
} from "../app-view-types";

export interface UseWorkspaceMutationsParams {
  runtime: RuntimeStatus | null;
  workspaces: WorkspaceView[];
  workspacesRef: MutableRefObject<WorkspaceView[]>;
  selectedWorkspaceId: string;
  selectedWorkspaceIdRef: MutableRefObject<string>;
  workspaceSelectionEpoch: MutableRefObject<number>;
  workspaceName: string;
  setWorkspaceName: Dispatch<SetStateAction<string>>;
  setWorkspaceError: Dispatch<SetStateAction<string | null>>;
  setWorkspaceListState: Dispatch<SetStateAction<WorkspaceListState>>;
  setWorkspaceCreateBusy: Dispatch<SetStateAction<boolean>>;
  workspaceCreateGuard: MutableRefObject<WorkspaceCreateGuard>;
  workspaceListGeneration: MutableRefObject<WorkspaceListRequestFence>;
  pendingWorkspaceRequestRef: MutableRefObject<PendingWorkspaceCreate | null>;
  setPendingWorkspaceRequest: Dispatch<SetStateAction<PendingWorkspaceCreate | null>>;
  updateWorkspaceProjection: (update: WorkspaceView[] | ((current: WorkspaceView[]) => WorkspaceView[])) => WorkspaceView[];
  selectWorkspace: (workspaceId: string) => void;
  refreshWorkspaces: (onAcceptedProjection?: (items: WorkspaceView[]) => void) => Promise<boolean>;
  draft: string;
  setDraft: Dispatch<SetStateAction<string>>;
  coworkerApi: ReturnType<typeof createCoworkerApi>;
  setHomeCoworkerSelections: Dispatch<SetStateAction<Record<string, HomeCoworkerSelection>>>;
  taskInputSelections: Record<string, TaskInputSelection[]>;
  setTaskInputSelections: Dispatch<SetStateAction<Record<string, TaskInputSelection[]>>>;
  setResourceNameCache: Dispatch<SetStateAction<Record<string, string>>>;
  taskSavingRef: MutableRefObject<boolean>;
  setTaskSaving: Dispatch<SetStateAction<boolean>>;
  setTaskSaveError: Dispatch<SetStateAction<string | null>>;
  pendingTaskSave: PendingTaskSave | null;
  setPendingTaskSave: Dispatch<SetStateAction<PendingTaskSave | null>>;
  setOpenedTask: Dispatch<SetStateAction<{ workspaceId: string; taskId: string } | null>>;
  requestPageNavigation: (target: Page) => boolean;
  workspacePolicyBusyRef: MutableRefObject<boolean>;
  setWorkspacePolicyBusy: Dispatch<SetStateAction<boolean>>;
  pendingWorkspacePolicyRequests: MutableRefObject<Map<string, PendingWorkspacePolicyUpdate>>;
  setWorkspacePolicyRequests: Dispatch<SetStateAction<PendingWorkspacePolicyUpdate[]>>;
  workspaceArchiveBusy: boolean;
  setWorkspaceArchiveBusy: Dispatch<SetStateAction<boolean>>;
  pendingWorkspaceArchive: MutableRefObject<{ workspaceId: string; version: number; requestId: string } | null>;
  workspaceRenameBusy: boolean;
  setWorkspaceRenameBusy: Dispatch<SetStateAction<boolean>>;
  setWorkspaceRenameError: Dispatch<SetStateAction<string | null>>;
  pendingWorkspaceRename: MutableRefObject<PendingRename | null>;
  workspaceDefaultAgentBusy: boolean;
  setWorkspaceDefaultAgentBusy: Dispatch<SetStateAction<boolean>>;
  instructionText: string;
  instructionBusy: boolean;
  setInstructionBusy: Dispatch<SetStateAction<boolean>>;
  setInstructionMessage: Dispatch<SetStateAction<string | null>>;
  workspaceInstructions: WorkspaceInstructionView[];
  setWorkspaceInstructions: Dispatch<SetStateAction<WorkspaceInstructionView[]>>;
  setLatestInstructionsAfterConflict: Dispatch<SetStateAction<string | null>>;
  instructionGeneration: MutableRefObject<number>;
  pendingInstructions: MutableRefObject<Map<string, PendingWorkspaceInstructionSave>>;
  instructionDrafts: MutableRefObject<WorkspaceInstructionDraftCache>;
  setResources: Dispatch<SetStateAction<ResourceView[]>>;
}

export function useWorkspaceMutations(params: UseWorkspaceMutationsParams) {
  const {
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
  } = params;

  const createWorkspace = async () => {
    if (runtime?.operatorReady !== true) {
      setWorkspaceError("Confirm authenticated local Runtime readiness before creating a Workspace.");
      return;
    }
    if (!workspaceCreateGuard.current.tryAcquire()) return;
    const pending = nextWorkspaceCreateRequest(workspaceName, pendingWorkspaceRequestRef.current, () => crypto.randomUUID());
    if (!pending) {
      setWorkspaceError(pendingWorkspaceRequestRef.current
        ? "Retry the existing Workspace request with its original name before starting another creation."
        : "Enter a Workspace name before creating it.");
      workspaceCreateGuard.current.release();
      return;
    }
    pendingWorkspaceRequestRef.current = pending;
    setPendingWorkspaceRequest(pending);
    const selectionEpochAtRequest = workspaceSelectionEpoch.current;
    setWorkspaceCreateBusy(true);
    setWorkspaceError(null);
    try {
      const created = await invoke<WorkspaceView>("create_workspace", {
        name: pending.name,
        requestId: pending.requestId,
      });
      workspaceListGeneration.current.commitCreated(created, (update) => updateWorkspaceProjection(update));
      if (canAutoSelectCreatedWorkspace(selectionEpochAtRequest, workspaceSelectionEpoch.current)) {
        selectWorkspace(created.workspaceId);
      }
      setWorkspaceName("");
      pendingWorkspaceRequestRef.current = null;
      setPendingWorkspaceRequest(null);
      setWorkspaceListState("READY");
    } catch (error) {
      setWorkspaceError(typeof error === "string" ? error : "Workspace could not be created.");
    } finally {
      setWorkspaceCreateBusy(false);
      workspaceCreateGuard.current.release();
    }
  };

  const updateHomeCoworkerSelection = useCallback((selection: HomeCoworkerSelection) => {
    setHomeCoworkerSelections((current) => ({ ...current, [selection.workspaceId]: selection }));
    setTaskSaveError(null);
  }, [setHomeCoworkerSelections, setTaskSaveError]);

  const saveTask = async (selection: HomeCoworkerSelection) => {
    if (taskSavingRef.current) return;
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    const objective = draft.trim();
    if (!workspace || workspace.status !== "ACTIVE") {
      setTaskSaveError("Choose an active Workspace before saving this Task.");
      return;
    }
    if (runtime?.operatorReady !== true) {
      setTaskSaveError("Start the local Runtime before saving a Task.");
      return;
    }
    if (!objective || new TextEncoder().encode(objective).byteLength > 32 * 1024) {
      setTaskSaveError("Enter a task description of up to 32 KiB.");
      return;
    }
    const requestedInputs = (taskInputSelections[workspace.workspaceId] ?? [])
      .map(({ workspaceId, resourceId, revisionId }) => ({ workspaceId, resourceId, revisionId }));
    if (selection.workspaceId !== workspace.workspaceId) {
      setTaskSaveError("The Coworker selection belongs to another Workspace. Select it again before saving.");
      return;
    }
    const selectedCoworkerId = selection.coworkerId;
    const selectedCoworkerVersion = selection.expectedVersion;
    if ((selectedCoworkerId === null) !== (selectedCoworkerVersion === null)
      || (selectedCoworkerId !== null && selection.status !== "ACTIVE")) {
      setTaskSaveError("Select an active Coworker, or explicitly choose Workspace defaults, before saving this Task.");
      return;
    }
    const canReplayPending = pendingTaskSave?.workspaceId === workspace.workspaceId
      && pendingTaskSave.objective === objective
      && pendingTaskSave.coworkerId === selectedCoworkerId
      && pendingTaskSave.expectedCoworkerVersion === selectedCoworkerVersion
      && JSON.stringify(pendingTaskSave.inputRefs) === JSON.stringify(requestedInputs);
    if (pendingTaskSave && !canReplayPending) {
      setTaskSaveError("A previous save may have reached the Runtime. Open Work in its original Workspace and check before creating a separate Task.");
      return;
    }
    taskSavingRef.current = true;
    setTaskSaving(true);
    setTaskSaveError(null);
    try {
      let pending: PendingTaskSave;
      if (canReplayPending && pendingTaskSave) {
        pending = pendingTaskSave;
      } else {
        const coworker = selectedCoworkerId ? await coworkerApi.get(selectedCoworkerId) : null;
        if (coworker && (coworker.workspace_id !== workspace.workspaceId || coworker.coworker_id !== selectedCoworkerId)) {
          throw new Error("The selected Coworker belongs to a different Workspace. Your draft is preserved.");
        }
        if (coworker?.status !== undefined && coworker.status !== "ACTIVE") {
          throw new Error(`The selected Coworker is ${coworker.status.toLowerCase()}. Choose an active Coworker before saving work.`);
        }
        if (coworker && coworker.version !== selectedCoworkerVersion) {
          throw new Error("The selected Coworker changed since you chose it. Refresh the selection and review its current settings before saving.");
        }
        const leadAgentBindingId = coworker?.revision.default_lead_agent_binding_id ?? workspace.defaultAgentBindingId;
        if (!leadAgentBindingId) {
          throw new Error("Choose an enabled lead agent in Settings or set one on the selected Coworker before saving a Task.");
        }
        pending = {
          workspaceId: workspace.workspaceId,
          objective,
          leadAgentBindingId,
          coworkerId: coworker?.coworker_id ?? null,
          expectedCoworkerVersion: selectedCoworkerVersion,
          inputRefs: requestedInputs,
          requestId: crypto.randomUUID(),
        };
      }
      setPendingTaskSave(pending);
      const saved = await invoke<TaskDetailView>("create_task", {
        workspaceId: pending.workspaceId,
        conversationId: null,
        sourceMessageRefs: [],
        objective: pending.objective,
        preferredLeadAgentBindingId: pending.leadAgentBindingId,
        coworkerId: pending.coworkerId,
        expectedCoworkerVersion: pending.expectedCoworkerVersion,
        inputRefs: pending.inputRefs,
        requestId: pending.requestId,
      });
      if (saved.workspaceId !== pending.workspaceId || saved.originCoworkerId !== pending.coworkerId
        || (saved.originCoworkerId !== null) !== (saved.originCoworkerRevision !== null)
        || saved.objective !== pending.objective
        || JSON.stringify(saved.inputRefs) !== JSON.stringify(pending.inputRefs)) {
        throw new Error("The Local Runtime returned a Task that does not match this save. Your draft is preserved; open Work to inspect the committed state.");
      }
      setPendingTaskSave(null);
      setTaskInputSelections((current) => ({ ...current, [pending.workspaceId]: [] }));
      if (selectedWorkspaceIdRef.current === pending.workspaceId) {
        if (draft.trim() === pending.objective) setDraft("");
        setOpenedTask({ workspaceId: pending.workspaceId, taskId: saved.taskId });
        requestPageNavigation("Work");
      }
    } catch (error) {
      setTaskSaveError(typeof error === "string" ? error : error instanceof Error ? error.message : "Task could not be saved. Retry to reconcile the same request.");
    } finally {
      taskSavingRef.current = false;
      setTaskSaving(false);
    }
  };

  const toggleTaskInput = (resource: { resourceId: string; resourceRevisionId: string; displayName: string }) => {
    if (!selectedWorkspaceId || taskSavingRef.current) return;
    setTaskSaveError(null);
    const selection: TaskInputSelection = {
      workspaceId: selectedWorkspaceId,
      resourceId: resource.resourceId,
      revisionId: resource.resourceRevisionId,
      displayName: resource.displayName,
    };
    setResourceNameCache((current) => ({ ...current, [resourceRefKey(selection)]: resource.displayName }));
    setTaskInputSelections((current) => {
      const items = current[selectedWorkspaceId] ?? [];
      const existing = items.find((item) => item.resourceId === resource.resourceId);
      const nextItems = !existing
        ? [...items, selection]
        : existing.revisionId === resource.resourceRevisionId
          ? items.filter((item) => item.resourceId !== resource.resourceId)
          : items.map((item) => item.resourceId === resource.resourceId ? selection : item);
      return { ...current, [selectedWorkspaceId]: nextItems };
    });
  };

  const removeTaskInput = (resourceId: string) => {
    setTaskInputSelections((current) => ({
      ...current,
      [selectedWorkspaceId]: (current[selectedWorkspaceId] ?? []).filter((item) => item.resourceId !== resourceId),
    }));
  };

  const clearTaskInputs = () => {
    setTaskInputSelections((current) => ({ ...current, [selectedWorkspaceId]: [] }));
    setTaskSaveError(null);
  };

  const updateWorkspacePolicy = async (replicationPolicy: string) => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || workspacePolicyBusyRef.current) return;
    workspacePolicyBusyRef.current = true;
    setWorkspacePolicyBusy(true);
    setWorkspaceError(null);
    const pending = workspacePolicyUpdateRequest(pendingWorkspacePolicyRequests.current, {
      workspaceId: workspace.workspaceId,
      expectedVersion: workspace.version,
      replicationPolicy,
    }, () => crypto.randomUUID());
    setWorkspacePolicyRequests([...pendingWorkspacePolicyRequests.current.values()]);
    try {
      const updated = await invoke<WorkspaceView>("update_workspace_policy", {
        workspaceId: workspace.workspaceId,
        replicationPolicy,
        expectedVersion: pending.expectedVersion,
        requestId: pending.requestId,
      });
      if (!isWorkspacePolicyUpdateResponse(updated, pending)) {
        throw new Error("The local Runtime did not confirm the requested Workspace policy version.");
      }
      clearWorkspacePolicyUpdateRequest(pendingWorkspacePolicyRequests.current, pending);
      setWorkspacePolicyRequests([...pendingWorkspacePolicyRequests.current.values()]);
      updateWorkspaceProjection((items) => mergeWorkspacePolicyProjection(items, updated));
    } catch (error) {
      const stale = error === "STALE_WORKSPACE_VERSION";
      if (stale) {
        clearWorkspacePolicyUpdateRequest(pendingWorkspacePolicyRequests.current, pending);
        setWorkspacePolicyRequests([...pendingWorkspacePolicyRequests.current.values()]);
      }
      let refreshedWorkspace: WorkspaceView | undefined;
      const refreshed = await refreshWorkspaces((items) => {
        refreshedWorkspace = items.find((item) => item.workspaceId === pending.workspaceId);
      });
      if (selectedWorkspaceIdRef.current === pending.workspaceId) {
        const latestWorkspace = refreshedWorkspace
          ?? workspacesRef.current.find((item) => item.workspaceId === pending.workspaceId);
        const refreshOutcome = workspacePolicyRefreshOutcome(latestWorkspace, pending);
        if (refreshOutcome === "CONFIRMED") {
          setWorkspaceError(null);
        } else {
          setWorkspaceError(stale
            ? refreshed
              ? "This Workspace changed before the setting was saved. Review its latest state before trying again."
              : "This Workspace changed before the setting was saved, and its latest state could not be checked. Refresh Workspaces before trying again."
            : refreshOutcome === "SUPERSEDED"
              ? "This Workspace changed while the update was in flight. Review its latest saved policy before trying again."
              : refreshed
                ? "The Workspace policy update could not be confirmed. Retry the exact update or refresh the Workspace status."
                : "The Workspace policy update could not be confirmed, and the Workspace list could not be refreshed. The exact request is retained for retry.");
        }
      }
    } finally {
      workspacePolicyBusyRef.current = false;
      setWorkspacePolicyBusy(false);
    }
  };

  const archiveWorkspace = async () => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || workspace.status !== "ACTIVE" || workspaceArchiveBusy) return;
    setWorkspaceArchiveBusy(true);
    setWorkspaceError(null);
    let pending = pendingWorkspaceArchive.current;
    if (!pending || pending.workspaceId !== workspace.workspaceId || pending.version !== workspace.version) {
      pending = { workspaceId: workspace.workspaceId, version: workspace.version, requestId: crypto.randomUUID() };
      pendingWorkspaceArchive.current = pending;
    }
    try {
      const updated = await invoke<WorkspaceView>("archive_workspace", {
        workspaceId: workspace.workspaceId,
        expectedVersion: workspace.version,
        requestId: pending.requestId,
      });
      pendingWorkspaceArchive.current = null;
      updateWorkspaceProjection((items) => items.map((item) => item.workspaceId === updated.workspaceId ? updated : item));
    } catch (error) {
      const message = typeof error === "string" ? error : "Workspace could not be archived.";
      await refreshWorkspaces();
      setWorkspaceError(message);
    } finally {
      setWorkspaceArchiveBusy(false);
    }
  };

  const renameWorkspace = async (draftName: string): Promise<boolean> => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || workspaceRenameBusy) return false;
    if (workspace.status !== "ACTIVE") {
      setWorkspaceRenameError(renameFailureMessage("ARCHIVED", null));
      return false;
    }
    const checked = validateWorkspaceName(draftName);
    if (!checked.ok) {
      setWorkspaceRenameError(checked.reason);
      return false;
    }
    setWorkspaceRenameBusy(true);
    setWorkspaceRenameError(null);
    const pending = nextRenameRequest(pendingWorkspaceRename.current, workspace.workspaceId, workspace.version, checked.name, () => crypto.randomUUID());
    pendingWorkspaceRename.current = pending;
    try {
      const updated = await invoke<WorkspaceView>("rename_workspace", {
        workspaceId: workspace.workspaceId,
        name: checked.name,
        expectedVersion: workspace.version,
        requestId: pending.requestId,
      });
      pendingWorkspaceRename.current = null;
      updateWorkspaceProjection((items) => items.map((item) => item.workspaceId === updated.workspaceId ? updated : item));
      return true;
    } catch (error) {
      const failure = classifyRenameFailure(typeof error === "string" ? error : "");
      if (failure !== "OTHER") pendingWorkspaceRename.current = null;
      let latestName: string | null = null;
      if (failure === "STALE" || failure === "ARCHIVED") {
        await refreshWorkspaces((items) => {
          latestName = items.find((item) => item.workspaceId === workspace.workspaceId)?.name ?? null;
        });
      }
      setWorkspaceRenameError(renameFailureMessage(failure, latestName));
      return false;
    } finally {
      setWorkspaceRenameBusy(false);
    }
  };

  const setWorkspaceDefaultAgent = async (agentBindingId: string | null) => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || workspaceDefaultAgentBusy) return;
    setWorkspaceDefaultAgentBusy(true);
    setWorkspaceError(null);
    try {
      const updated = await invoke<WorkspaceView>("set_workspace_default_agent_binding", {
        workspaceId: workspace.workspaceId,
        agentBindingId,
        expectedVersion: workspace.version,
        requestId: crypto.randomUUID(),
      });
      updateWorkspaceProjection((items) => items.map((item) => item.workspaceId === updated.workspaceId ? updated : item));
    } catch {
      setWorkspaceError("Workspace lead agent could not be updated. Refresh the Workspace and try again.");
      await refreshWorkspaces();
    } finally {
      setWorkspaceDefaultAgentBusy(false);
    }
  };

  const saveWorkspaceInstructions = async () => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || instructionBusy || workspace.status !== "ACTIVE") return;
    const generation = instructionGeneration.current;
    const size = workspaceInstructionByteLength(instructionText);
    if (size > 64 * 1024) {
      setInstructionMessage("Workspace instructions are limited to 64 KiB of UTF-8 text.");
      return;
    }
    const pending = getOrCreateWorkspaceInstructionSave(pendingInstructions.current, {
      workspaceId: workspace.workspaceId,
      text: instructionText,
      expectedVersion: workspace.version,
      parentRevisions: workspaceInstructions.length > 0 ? [workspaceInstructions[workspaceInstructions.length - 1].revision] : [],
    }, () => crypto.randomUUID());
    pendingInstructions.current.set(workspace.workspaceId, pending);
    setInstructionBusy(true);
    setInstructionMessage("Saving a versioned Workspace instruction revision…");
    const requestContext = { workspaceId: workspace.workspaceId, generation };
    const isCurrent = () => canApplyWorkspaceInstructionResponse(
      requestContext,
      { workspaceId: selectedWorkspaceIdRef.current, generation: instructionGeneration.current },
    );
    let resourceImported = false;
    try {
      try {
        const bytes = new TextEncoder().encode(pending.text);
        let binary = "";
        for (let offset = 0; offset < bytes.length; offset += 0x8000) {
          binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
        }
        const resource = await invoke<ResourceView>("import_resource", {
          workspaceId: workspace.workspaceId,
          displayName: "workspace-instructions.txt",
          mediaType: "text/plain; charset=utf-8",
          contentBase64: btoa(binary),
          requestId: `${pending.resourceRequestId}-instructions`,
        });
        resourceImported = true;
        if (isCurrent()) {
          setResources((current) => [resource, ...current.filter((item) => item.resourceId !== resource.resourceId)]);
        }
        await invoke<WorkspaceInstructionView>("create_workspace_instruction_revision", {
          workspaceId: workspace.workspaceId,
          expectedVersion: pending.expectedVersion,
          parentRevisions: pending.parentRevisions,
          resourceId: resource.resourceId,
          resourceRevisionId: resource.resourceRevisionId,
          contentDigest: resource.contentDigest,
          requestId: pending.requestId,
        });
      } catch (error) {
        const stale = typeof error === "string" && error.includes("STALE_WORKSPACE_VERSION");
        const failureKind = instructionSaveFailureKind({ stale, resourceImported });
        if (failureKind === "STALE" || failureKind === "STALE_AFTER_RESOURCE_IMPORT") {
          clearWorkspaceInstructionSave(pendingInstructions.current, workspace.workspaceId, pending.requestId);
          if (isCurrent()) {
            setInstructionMessage(failureKind === "STALE_AFTER_RESOURCE_IMPORT"
              ? "This Workspace changed while you were editing. No instruction revision was saved; the text Resource was imported and remains in the Library. Your draft is still here. Review the latest revision before saving again."
              : "This Workspace changed while you were editing. Your text is still here; review the latest revision, then save again.");
          }
          await refreshWorkspaces();
          try {
            const revisions = await invoke<WorkspaceInstructionView[]>("list_workspace_instructions", { workspaceId: workspace.workspaceId });
            if (isCurrent()) {
              setWorkspaceInstructions(revisions);
              const latestResourceId = revisions[revisions.length - 1]?.contentRef.resource_id;
              const latestRevisionId = revisions[revisions.length - 1]?.contentRef.revision_id;
              if (latestResourceId && latestRevisionId) {
                const latestText = await invoke<string>("preview_resource_text", {
                  workspaceId: workspace.workspaceId,
                  resourceId: latestResourceId,
                  revisionId: latestRevisionId,
                });
                if (isCurrent()) {
                  setLatestInstructionsAfterConflict(latestText);
                }
              }
            }
          } catch (reloadError) {
            const detail = typeof reloadError === "string" ? reloadError : reloadError instanceof Error ? reloadError.message : "";
            if (detail.includes("revision changed after selection") && isCurrent()) {
              setInstructionMessage("The latest saved instruction points to a Resource revision that has advanced. Newer bytes were not substituted; your draft is still here.");
            }
          }
        } else if (isCurrent()) {
          setInstructionMessage(failureKind === "RESOURCE_IMPORTED"
            ? "The text Resource was imported, but its instruction revision was not confirmed. It may remain in the Library. Retry this unchanged draft to reconcile with the same request IDs."
            : typeof error === "string"
              ? error
              : "Workspace instructions could not be saved. Retry to safely resume the same request.");
        }
        return;
      }

      clearWorkspaceInstructionSave(pendingInstructions.current, workspace.workspaceId, pending.requestId);
      instructionDrafts.current.delete(workspace.workspaceId);
      if (isCurrent()) {
        setInstructionMessage("Workspace instructions saved. New Tasks can pin this revision; existing Tasks remain unchanged.");
        setLatestInstructionsAfterConflict(null);
      }
      const workspaceRefreshed = await refreshWorkspaces();
      let historyRefreshed = false;
      try {
        const revisions = await invoke<WorkspaceInstructionView[]>("list_workspace_instructions", { workspaceId: workspace.workspaceId });
        historyRefreshed = true;
        if (isCurrent()) setWorkspaceInstructions(revisions);
      } catch {
        historyRefreshed = false;
      }
      if (isCurrent() && instructionSaveRefreshKind({ workspace: workspaceRefreshed, history: historyRefreshed }) === "REFRESH_PENDING") {
        setInstructionMessage("Workspace instructions were saved, but current status or history could not refresh. The revision is committed; reopen Settings or switch back to refresh it.");
      }
    } finally {
      setInstructionBusy(false);
    }
  };

  return {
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
  };
}
