import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { WorkspaceListState } from "../workspaces/WorkspaceFirstRun";
import type { AgentProviderKey } from "../agents/agent-catalog-api";
import { desktopAgentCatalogApi } from "../agents/desktop-agent-catalog-api";
import { desktopAgentControlDescriptorApi } from "../agents/desktop-agent-control-api";
import {
  AgentBindingRefreshFence,
  agentBindingMutationFailureMessage,
  agentBindingMutationSuccessMessage,
  clearAgentBindingMutationRequest,
  clearAgentActionBusyIfMatches,
  getOrCreateAgentBindingMutationRequest,
  mergeAgentBindingProjection,
  mergeAgentBindingProjections,
  reconcileAgentBindingMutationRequests,
  type AgentActionFeedbackByWorkspace,
  type AgentActionFeedback,
  type PendingAgentBindingMutation,
} from "../agents/agent-binding-mutation.ts";
import {
  mergeWorkspaceListProjection,
  reconcileWorkspacePolicyUpdateRequests,
  type PendingWorkspacePolicyUpdate,
} from "../workspaces/workspace-policy.ts";
import { WorkspaceListRequestFence } from "../workspaces/workspace-onboarding.ts";
import type {
  RuntimeDrainReceiptView,
  RuntimeStopPreviewView,
  RuntimeStopState,
  StopPreviewState,
} from "../runtime/runtime-stop-state.ts";
import type {
  AgentBindingPageView,
  AgentBindingView,
  AgentInstallationView,
  AgentProfilePageView,
  AgentProfileView,
  RuntimeLifecycleView,
  RuntimeStatus,
  RuntimeWorkspaceBindingView,
  WorkspaceView,
} from "../app-view-types";

export function profileHasFreshAdmissionOffer(profile: AgentProfileView): boolean {
  const latest = [...profile.observations].sort((left, right) => Date.parse(right.observedAt) - Date.parse(left.observedAt))[0];
  return !!latest
    && latest.compatible
    && Number.isFinite(Date.parse(latest.offerExpiresAt))
    && Date.parse(latest.offerExpiresAt) > Date.now()
    && (latest.readiness === "AVAILABLE" || latest.readiness === "STARTABLE" || latest.readiness === "READY");
}

export interface UseRuntimeAndAgentActionsParams {
  runtime: RuntimeStatus | null;
  setRuntime: Dispatch<SetStateAction<RuntimeStatus | null>>;
  setRuntimeError: Dispatch<SetStateAction<string | null>>;
  runtimeLifecycle: { identity: string; view: RuntimeLifecycleView } | null;
  setRuntimeLifecycle: Dispatch<SetStateAction<{ identity: string; view: RuntimeLifecycleView } | null>>;
  setRuntimeLifecycleLoading: Dispatch<SetStateAction<boolean>>;
  setRuntimeLifecycleError: Dispatch<SetStateAction<string | null>>;
  runtimeRefreshGeneration: MutableRefObject<number>;
  setRuntimeStop: Dispatch<SetStateAction<RuntimeStopState>>;
  setStopPreview: Dispatch<SetStateAction<StopPreviewState>>;
  workspaces: WorkspaceView[];
  workspacesRef: MutableRefObject<WorkspaceView[]>;
  selectedWorkspaceId: string;
  selectedWorkspaceIdRef: MutableRefObject<string>;
  workspaceListGeneration: MutableRefObject<WorkspaceListRequestFence>;
  setWorkspaceListState: Dispatch<SetStateAction<WorkspaceListState>>;
  setWorkspaceError: Dispatch<SetStateAction<string | null>>;
  pendingWorkspacePolicyRequests: MutableRefObject<Map<string, PendingWorkspacePolicyUpdate>>;
  setWorkspacePolicyRequests: Dispatch<SetStateAction<PendingWorkspacePolicyUpdate[]>>;
  updateWorkspaceProjection: (update: WorkspaceView[] | ((current: WorkspaceView[]) => WorkspaceView[])) => WorkspaceView[];
  setAgentInstallations: Dispatch<SetStateAction<AgentInstallationView[]>>;
  setAgentInstallationError: Dispatch<SetStateAction<string | null>>;
  agentProfiles: AgentProfileView[];
  setAgentProfiles: Dispatch<SetStateAction<AgentProfileView[]>>;
  setAgentProfileError: Dispatch<SetStateAction<string | null>>;
  agentProfilesGeneration: MutableRefObject<AgentBindingRefreshFence>;
  setAgentBindings: Dispatch<SetStateAction<AgentBindingView[]>>;
  setAgentBindingError: Dispatch<SetStateAction<string | null>>;
  agentBindingsGeneration: MutableRefObject<AgentBindingRefreshFence>;
  pendingAgentBindingMutations: MutableRefObject<Map<string, PendingAgentBindingMutation>>;
  setAgentActionFeedback: Dispatch<SetStateAction<AgentActionFeedbackByWorkspace>>;
  updateAgentActionFeedback: (workspaceId: string, update: Partial<AgentActionFeedback>) => void;
  runtimeBindings: RuntimeWorkspaceBindingView[];
  setRuntimeBindings: Dispatch<SetStateAction<RuntimeWorkspaceBindingView[]>>;
  setRuntimeBindingError: Dispatch<SetStateAction<string | null>>;
  setRuntimeBindingsLoading: Dispatch<SetStateAction<boolean>>;
  setRuntimeEnrollmentBusy: Dispatch<SetStateAction<boolean>>;
  setRuntimeEnrollmentMessage: Dispatch<SetStateAction<string | null>>;
  setRuntimeEnrollmentError: Dispatch<SetStateAction<string | null>>;
}

export function useRuntimeAndAgentActions(params: UseRuntimeAndAgentActionsParams) {
  const {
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
  } = params;

  const refreshRuntime = async () => {
    const generation = ++runtimeRefreshGeneration.current;
    setRuntime(null);
    setRuntimeError(null);
    setRuntimeLifecycle(null);
    setRuntimeLifecycleLoading(false);
    setRuntimeLifecycleError(null);
    try {
      const status = await invoke<RuntimeStatus>("get_runtime_status");
      if (generation !== runtimeRefreshGeneration.current) return;
      setRuntime(status);
      setRuntimeError(status.detail);
      const runtimeId = status.runtimeId;
      const incarnationId = status.localIncarnationId;
      if (!status.operatorReady || !runtimeId || !incarnationId) {
        setRuntimeLifecycle(null);
        setRuntimeLifecycleLoading(false);
        setRuntimeLifecycleError(null);
        return;
      }
      const identity = `${runtimeId}:${incarnationId}`;
      setRuntimeLifecycle(null);
      setRuntimeLifecycleLoading(true);
      setRuntimeLifecycleError(null);
      try {
        const view = await invoke<RuntimeLifecycleView>("get_runtime_lifecycle", { runtimeId, incarnationId });
        if (generation !== runtimeRefreshGeneration.current) return;
        if (view.runtimeId !== runtimeId || view.incarnation.runtimeId !== runtimeId || view.incarnation.runtimeIncarnationId !== incarnationId) {
          throw new Error("Lifecycle identity changed");
        }
        setRuntimeLifecycle({ identity, view });
        setRuntimeLifecycleLoading(false);
      } catch {
        if (generation === runtimeRefreshGeneration.current) {
          setRuntimeLifecycleLoading(false);
          setRuntimeLifecycleError("Persisted Runtime lifecycle details are unavailable for this incarnation.");
        }
      }
    } catch {
      if (generation !== runtimeRefreshGeneration.current) return;
      setRuntime(null);
      setRuntimeLifecycle(null);
      setRuntimeLifecycleLoading(false);
      setRuntimeLifecycleError(null);
      setRuntimeError("Desktop Runtime status is unavailable.");
    }
  };

  const requestRuntimeStop = async () => {
    const runtimeId = runtime?.runtimeId;
    const incarnationId = runtime?.localIncarnationId;
    const version = runtimeLifecycle?.view.incarnation.version;
    if (!runtime?.operatorReady || !runtimeId || !incarnationId || !version
      || runtimeLifecycle?.identity !== `${runtimeId}:${incarnationId}`) {
      setRuntimeStop({ status: "ERROR", message: "The local Runtime lifecycle is not connected." });
      return;
    }
    setRuntimeStop({ status: "BUSY" });
    try {
      const receipt = await invoke<RuntimeDrainReceiptView>("request_local_runtime_stop", {
        runtimeId,
        incarnationId,
        drainChoice: "STOP_ANYWAY",
        expectedVersion: version,
        idempotencyKey: crypto.randomUUID(),
      });
      setRuntimeStop({ status: "DONE", receipt });
      if (receipt.accepted) void refreshRuntime();
    } catch {
      setRuntimeStop({ status: "ERROR", message: "The Runtime did not accept the stop request." });
    }
  };

  const previewRuntimeStop = async () => {
    const runtimeId = runtime?.runtimeId;
    const incarnationId = runtime?.localIncarnationId;
    if (!runtime?.operatorReady || !runtimeId || !incarnationId) {
      setStopPreview({ status: "ERROR", message: "The local Runtime is not connected." });
      return;
    }
    setStopPreview({ status: "LOADING" });
    try {
      const preview = await invoke<RuntimeStopPreviewView>("get_runtime_stop_preview", { runtimeId, incarnationId });
      setStopPreview({ status: "READY", preview });
    } catch {
      setStopPreview({ status: "ERROR", message: "The Runtime did not return a stop preview." });
    }
  };

  const refreshWorkspaces = async (onAcceptedProjection?: (items: WorkspaceView[]) => void) => {
    const generation = workspaceListGeneration.current.begin();
    setWorkspaceListState("LOADING");
    setWorkspaceError(null);
    try {
      const items = await invoke<WorkspaceView[]>("list_workspaces");
      if (!workspaceListGeneration.current.isCurrent(generation)) return false;
      reconcileWorkspacePolicyUpdateRequests(pendingWorkspacePolicyRequests.current, items);
      setWorkspacePolicyRequests([...pendingWorkspacePolicyRequests.current.values()]);
      const projection = updateWorkspaceProjection((current) => mergeWorkspaceListProjection(current, items));
      onAcceptedProjection?.(projection);
      setWorkspaceError(null);
      setWorkspaceListState("READY");
      return true;
    } catch {
      if (workspaceListGeneration.current.isCurrent(generation)) {
        setWorkspaceError("Workspace list is unavailable until the authenticated local Operator API is ready.");
        setWorkspaceListState("ERROR");
      }
      return false;
    }
  };

  const refreshAgentInstallations = async () => {
    try {
      setAgentInstallations(await invoke<AgentInstallationView[]>("list_agent_installations"));
      setAgentInstallationError(null);
    } catch {
      setAgentInstallationError("Installed agent inventory is unavailable until the local Operator API is ready.");
    }
  };

  const refreshAgentProfiles = async (workspaceId: string) => {
    if (!workspaceId) { setAgentProfiles([]); setAgentProfileError(null); return; }
    const generation = agentProfilesGeneration.current.begin(workspaceId);
    try {
      const page = await invoke<AgentProfilePageView>("list_agent_profiles", { workspaceId });
      if (!agentProfilesGeneration.current.isCurrent(workspaceId, generation, selectedWorkspaceIdRef.current)) return;
      setAgentProfiles(page.items);
      setAgentProfileError(null);
    } catch {
      if (!agentProfilesGeneration.current.isCurrent(workspaceId, generation, selectedWorkspaceIdRef.current)) return;
      setAgentProfiles([]);
      setAgentProfileError("Agent profiles and current Runtime offers are unavailable. Start the local Runtime and try again.");
    }
  };

  const refreshAgentBindings = async (workspaceId: string) => {
    if (!workspaceId) { setAgentBindings([]); setAgentBindingError(null); return []; }
    const generation = agentBindingsGeneration.current.begin(workspaceId);
    try {
      const page = await invoke<AgentBindingPageView>("list_agent_bindings", { workspaceId });
      if (!agentBindingsGeneration.current.isCurrent(workspaceId, generation, selectedWorkspaceIdRef.current)) return null;
      setAgentBindings(current => mergeAgentBindingProjections(current, page.items));
      reconcileAgentBindingMutationRequests(pendingAgentBindingMutations.current, workspaceId, page.items);
      setAgentBindingError(null);
      return page.items;
    } catch {
      if (agentBindingsGeneration.current.isCurrent(workspaceId, generation, selectedWorkspaceIdRef.current)) {
        setAgentBindingError("Workspace agent bindings are unavailable. Start the local Runtime and try again.");
      }
      return null;
    }
  };

  const refreshRuntimeBindings = async (workspaceId: string) => {
    if (!workspaceId) { setRuntimeBindings([]); setRuntimeBindingError(null); setRuntimeBindingsLoading(false); return; }
    setRuntimeBindingsLoading(true);
    try {
      const bindings = await invoke<RuntimeWorkspaceBindingView[]>("list_workspace_runtime_bindings", { workspaceId });
      if (selectedWorkspaceIdRef.current === workspaceId) {
        setRuntimeBindings(bindings);
        setRuntimeBindingError(null);
        setRuntimeBindingsLoading(false);
      }
    } catch {
      if (selectedWorkspaceIdRef.current === workspaceId) {
        setRuntimeBindings([]);
        setRuntimeBindingError("This computer’s Workspace enrollment could not be checked. Start the local Runtime and refresh.");
        setRuntimeBindingsLoading(false);
      }
    }
  };

  const enrollLocalRuntime = async () => {
    const workspace = workspaces.find((item) => item.workspaceId === selectedWorkspaceId);
    if (!workspace || !runtime?.runtimeId) return;
    setRuntimeEnrollmentBusy(true);
    setRuntimeEnrollmentMessage(null);
    setRuntimeEnrollmentError(null);
    try {
      await invoke<RuntimeWorkspaceBindingView>("enroll_local_runtime", {
        workspaceId: workspace.workspaceId,
        expectedWorkspaceVersion: workspace.version,
        requestId: crypto.randomUUID(),
      });
      setRuntimeEnrollmentMessage(`This computer is now enrolled in ${workspace.name}. This authorizes its local execution role but does not start an agent or execute a Task.`);
      await refreshRuntimeBindings(workspace.workspaceId);
    } catch {
      setRuntimeEnrollmentError("This computer could not be enrolled. Refresh the Workspace and Runtime status, then try again.");
    } finally {
      setRuntimeEnrollmentBusy(false);
    }
  };

  const probeAgentProfile = async (providerKey: AgentProviderKey) => {
    const workspaceId = selectedWorkspaceIdRef.current;
    if (!workspaceId) return;
    const action = providerKey === "CODEX" ? "probe" : "probe:OPENCODE";
    const displayName = providerKey === "CODEX" ? "Codex" : "OpenCode";
    const isCurrentWorkspace = () => selectedWorkspaceIdRef.current === workspaceId;
    updateAgentActionFeedback(workspaceId, { busy: action, message: null, error: null });
    try {
      if (!workspaceId || !runtimeBindings.some((binding) => binding.workspaceId === workspaceId && binding.runtimeId === runtime?.runtimeId && binding.status === "ACTIVE")) {
        if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { error: `Enroll this computer in the selected Workspace before probing ${displayName}.` });
        return;
      }
      const profile = providerKey === "CODEX"
        ? await desktopAgentCatalogApi.probeCodex(workspaceId)
        : await desktopAgentCatalogApi.probeOpenCode(workspaceId);
      if (profile.providerKey !== providerKey) {
        throw new Error("The local Runtime returned a different agent profile than requested.");
      }
      if (!isCurrentWorkspace()) return;
      setAgentProfiles((profiles) => [profile, ...profiles.filter((item) => item.agentProfileId !== profile.agentProfileId)]);
      updateAgentActionFeedback(workspaceId, { message: providerKey === "OPENCODE"
        ? "OpenCode profile probe finished. The refreshed catalog is display-only; authentication, inference, model selection, and Task execution are not qualified."
        : "Codex profile probe completed. Review the current offer below; this does not validate model entitlement or run a Task." });
      await refreshAgentInstallations();
      if (isCurrentWorkspace()) await refreshAgentProfiles(workspaceId);
    } catch {
      if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { error: `${displayName} profile probe could not complete. The local Runtime or probe route may be unavailable; refresh Runtime status and try again.` });
    } finally {
      setAgentActionFeedback(current => clearAgentActionBusyIfMatches(current, workspaceId, action));
    }
  };

  const probeCodexProfile = () => probeAgentProfile("CODEX");
  const probeOpenCodeProfile = () => probeAgentProfile("OPENCODE");

  const createAgentBinding = async (profile: AgentProfileView, leadEligible: boolean) => {
    const workspaceId = selectedWorkspaceIdRef.current;
    if (!workspaceId) return;
    const isCurrentWorkspace = () => selectedWorkspaceIdRef.current === workspaceId;
    if (!profileHasFreshAdmissionOffer(profile)) {
      if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { error: "Refresh the profile and confirm a fresh compatible Runtime offer before creating a binding." });
      return;
    }
    if (!runtimeBindings.some((binding) => binding.workspaceId === workspaceId && binding.runtimeId === runtime?.runtimeId && binding.status === "ACTIVE")) {
      if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { error: "Enroll this computer in the selected Workspace before creating an agent binding." });
      return;
    }
    const action = `create:${profile.agentProfileId}`;
    updateAgentActionFeedback(workspaceId, { busy: action, message: null, error: null });
    try {
      await invoke<AgentBindingView>("create_agent_binding", {
        workspaceId,
        agentProfileId: profile.agentProfileId,
        leadEligible,
        runtimeId: runtime?.runtimeId ?? null,
        requestId: crypto.randomUUID(),
      });
      if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { message: `${profile.displayName} was added to this Workspace in the disabled state. Enable it separately when you are ready.` });
      await refreshAgentBindings(workspaceId);
    } catch {
      if (isCurrentWorkspace()) updateAgentActionFeedback(workspaceId, { error: "The Workspace binding could not be created. Refresh the profile and selected Workspace, then try again." });
    } finally {
      setAgentActionFeedback(current => clearAgentActionBusyIfMatches(current, workspaceId, action));
    }
  };

  const changeAgentBindingState = async (binding: AgentBindingView, operation: "enable" | "disable") => {
    if (selectedWorkspaceIdRef.current !== binding.workspaceId) return;
    const currentWorkspace = workspacesRef.current.find((item) => item.workspaceId === binding.workspaceId);
    if (operation === "enable" && !runtimeBindings.some((item) => item.workspaceId === binding.workspaceId && item.runtimeId === runtime?.runtimeId && item.status === "ACTIVE")) {
      updateAgentActionFeedback(binding.workspaceId, { error: "Enroll this computer in the selected Workspace before enabling an agent." });
      return;
    }
    if (operation === "disable" && currentWorkspace?.defaultAgentBindingId === binding.agentBindingId) {
      updateAgentActionFeedback(binding.workspaceId, { error: "Clear or change the Workspace default before disabling this agent." });
      return;
    }
    const pending = getOrCreateAgentBindingMutationRequest(pendingAgentBindingMutations.current, {
      operation,
      workspaceId: binding.workspaceId,
      agentBindingId: binding.agentBindingId,
      expectedVersion: binding.version,
    }, () => crypto.randomUUID());
    const command = operation === "enable" ? "enable_agent_binding" : "disable_agent_binding";
    const desiredEnabled = operation === "enable";
    const busyAction = `${operation}:${binding.agentBindingId}`;
    const isCurrentWorkspace = () => selectedWorkspaceIdRef.current === binding.workspaceId;
    updateAgentActionFeedback(binding.workspaceId, { busy: busyAction });
    if (isCurrentWorkspace()) {
      updateAgentActionFeedback(binding.workspaceId, { message: null, error: null });
    }
    try {
      let descriptorRevision: string | null = null;
      if (operation === "enable"
        && agentProfiles.find(profile => profile.agentProfileId === binding.agentProfileId)?.providerKey === "OPENCODE") {
        const descriptor = await desktopAgentControlDescriptorApi.get(binding.workspaceId, binding.agentProfileId)
          .catch(() => desktopAgentControlDescriptorApi.refresh(binding.workspaceId, binding.agentProfileId));
        descriptorRevision = descriptor.descriptor_digest;
      }
      const updated = await invoke<AgentBindingView>(command, {
        workspaceId: binding.workspaceId,
        agentBindingId: binding.agentBindingId,
        expectedVersion: binding.version,
        requestId: pending.requestId,
        ...(operation === "enable" ? { descriptorRevision } : {}),
      });
      if (updated.workspaceId !== binding.workspaceId
        || updated.agentBindingId !== binding.agentBindingId
        || updated.version <= binding.version
        || updated.enabled !== desiredEnabled) {
        throw new Error("The AgentBinding mutation response did not match its request.");
      }
      clearAgentBindingMutationRequest(pendingAgentBindingMutations.current, pending);
      if (isCurrentWorkspace()) {
        setAgentBindings(current => mergeAgentBindingProjection(current, updated));
        updateAgentActionFeedback(binding.workspaceId, { message: operation === "enable"
          ? "This agent is enabled for future work. It will not become the Workspace default or start anything on its own."
          : "New Conversation and Task sessions cannot use this agent. Sessions already admitted stay attached; later Task steps may need another enabled agent." });
      }
      const refreshed = await refreshAgentBindings(binding.workspaceId);
      if (isCurrentWorkspace()) {
        const latestBinding = refreshed === null
          ? updated
          : mergeAgentBindingProjections([updated], refreshed).find(item => item.workspaceId === binding.workspaceId && item.agentBindingId === binding.agentBindingId);
        updateAgentActionFeedback(binding.workspaceId, {
          message: agentBindingMutationSuccessMessage(operation, latestBinding, refreshed !== null),
        });
      }
    } catch {
      const [refreshed, workspaceRefreshed] = await Promise.all([
        refreshAgentBindings(binding.workspaceId),
        operation === "disable" ? refreshWorkspaces() : Promise.resolve(true),
      ]);
      const current = refreshed?.find(item => item.workspaceId === binding.workspaceId && item.agentBindingId === binding.agentBindingId);
      if (isCurrentWorkspace()) {
        const latestWorkspace = workspaceRefreshed
          ? workspacesRef.current.find(item => item.workspaceId === binding.workspaceId)
          : undefined;
        updateAgentActionFeedback(binding.workspaceId, { error: agentBindingMutationFailureMessage(
          operation,
          binding.agentBindingId,
          binding.version,
          current,
          latestWorkspace?.defaultAgentBindingId,
        ) });
      }
    } finally {
      setAgentActionFeedback(current => clearAgentActionBusyIfMatches(current, binding.workspaceId, busyAction));
    }
  };

  const enableAgentBinding = (binding: AgentBindingView) => changeAgentBindingState(binding, "enable");
  const disableAgentBinding = (binding: AgentBindingView) => changeAgentBindingState(binding, "disable");

  return {
    refreshRuntime,
    requestRuntimeStop,
    previewRuntimeStop,
    refreshWorkspaces,
    refreshAgentInstallations,
    refreshAgentProfiles,
    refreshAgentBindings,
    refreshRuntimeBindings,
    enrollLocalRuntime,
    probeAgentProfile,
    probeCodexProfile,
    probeOpenCodeProfile,
    createAgentBinding,
    changeAgentBindingState,
    enableAgentBinding,
    disableAgentBinding,
  };
}
