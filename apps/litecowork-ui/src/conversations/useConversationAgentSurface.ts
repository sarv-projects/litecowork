import { useEffect, useMemo, useState } from "react";
import { desktopAgentControlDescriptorApi } from "../agents/desktop-agent-control-api";
import type { ConversationAgentBindingOption } from "./conversation-agent-selection";
import {
  deriveConversationAgentSurface,
  extractConversationNativeTokens,
  type AgentControlDescriptor,
} from "./conversation-agent-surface";
import {
  deriveModelPicker,
  type ModelSelection,
} from "./conversation-model-picker";
import type { AttachmentChip } from "./conversation-attachments";

export interface SelectedModelOptionsState {
  scopeKey: string;
  model: string | null;
  effort: string | null;
  modelSelection: ModelSelection | null;
}

export interface AgentDescriptorLoadState {
  bindingId: string | null;
  status: "LOADING" | "READY" | "FAILED";
  descriptor: AgentControlDescriptor | null;
  observedAt: string | null;
  reason: string | null;
}

export interface EffortControlView {
  optionId: string;
  values: string[];
  selected: string | null;
}

export function useConversationAgentSurface(params: {
  workspaceId: string;
  selectedId: string | null;
  selectedAgentBindingId: string | null;
  selectedBinding: ConversationAgentBindingOption | null;
  selectedBindingEligible: boolean;
  operatorReady: boolean;
  composerDraft: string;
  chips: AttachmentChip[];
}) {
  const {
    workspaceId,
    selectedId,
    selectedAgentBindingId,
    selectedBinding,
    selectedBindingEligible,
    operatorReady,
    composerDraft,
    chips,
  } = params;

  const [agentDescriptorLoad, setAgentDescriptorLoad] = useState<AgentDescriptorLoadState>({
    bindingId: null,
    status: "LOADING",
    descriptor: null,
    observedAt: null,
    reason: null,
  });

  useEffect(() => {
    if (!workspaceId || !selectedBinding || !selectedBindingEligible) {
      setAgentDescriptorLoad({
        bindingId: selectedAgentBindingId,
        status: "FAILED",
        descriptor: null,
        observedAt: null,
        reason: "Select an available agent to send",
      });
      return;
    }
    const bindingId = selectedBinding.agentBindingId;
    const profileId = selectedBinding.agentProfileId;
    let cancelled = false;
    setAgentDescriptorLoad({
      bindingId,
      status: "LOADING",
      descriptor: null,
      observedAt: null,
      reason: "Checking agent controls…",
    });
    const observedAt = new Date().toISOString();
    void desktopAgentControlDescriptorApi.get(workspaceId, profileId)
      .catch(() => desktopAgentControlDescriptorApi.refresh(workspaceId, profileId))
      .then((descriptor: AgentControlDescriptor) => {
        if (cancelled) return;
        setAgentDescriptorLoad({
          bindingId,
          status: "READY",
          descriptor,
          observedAt,
          reason: null,
        });
      })
      .catch(() => {
        if (cancelled) return;
        setAgentDescriptorLoad({
          bindingId,
          status: "FAILED",
          descriptor: null,
          observedAt: null,
          reason: "Refresh this agent’s current controls before sending.",
        });
      });
    return () => {
      cancelled = true;
    };
  }, [
    workspaceId,
    selectedAgentBindingId,
    selectedBindingEligible,
    selectedBinding?.agentBindingId,
    selectedBinding?.agentProfileId,
  ]);

  const composerAttachments = chips.map(chip => ({
    id: chip.resourceId,
    kind: "RESOURCE" as const,
    name: chip.displayName,
  }));

  const [selectedModelOptions, setSelectedModelOptions] = useState<SelectedModelOptionsState>({
    scopeKey: "",
    model: null,
    effort: null,
    modelSelection: null,
  });

  const modelOptionScopeKey = selectedBinding
    && agentDescriptorLoad.bindingId === selectedBinding.agentBindingId
    && agentDescriptorLoad.descriptor
    ? JSON.stringify([workspaceId, selectedBinding.agentBindingId, agentDescriptorLoad.descriptor.descriptor_digest])
    : "";

  const activeModelChoice = modelOptionScopeKey && selectedModelOptions.scopeKey === modelOptionScopeKey
    ? { model: selectedModelOptions.model, effort: selectedModelOptions.effort, modelSelection: selectedModelOptions.modelSelection }
    : { model: null, effort: null, modelSelection: null };

  const selectedDescriptorOptions = useMemo<Record<string, unknown>>(() => {
    const descriptor = agentDescriptorLoad.descriptor;
    if (!descriptor || !modelOptionScopeKey) return {};
    const declaredOptions = descriptor.session_options?.options ?? [];
    const next: Record<string, unknown> = {};
    if (activeModelChoice.modelSelection && activeModelChoice.modelSelection.descriptorRevision === descriptor.descriptor_digest) {
      next[activeModelChoice.modelSelection.optionId] = activeModelChoice.modelSelection.providerModelId;
    }
    if (activeModelChoice.effort) {
      const effortOpt = declaredOptions.find(opt => opt.semantic_hint === "EFFORT");
      if (effortOpt) next[effortOpt.option_id] = activeModelChoice.effort;
    }
    return next;
  }, [agentDescriptorLoad.descriptor, modelOptionScopeKey, activeModelChoice.modelSelection, activeModelChoice.effort]);

  const agentSurface = (() => {
    if (!workspaceId || !selectedBinding || !selectedBindingEligible) {
      return { status: "BLOCKED" as const, reason: "Select an available agent to send", resourcesSupported: false, surface: null };
    }
    if (agentDescriptorLoad.bindingId !== selectedBinding.agentBindingId) {
      return { status: "BLOCKED" as const, reason: "Checking agent controls…", resourcesSupported: false, surface: null };
    }
    if (agentDescriptorLoad.status === "LOADING") {
      return { status: "BLOCKED" as const, reason: agentDescriptorLoad.reason ?? "Checking agent controls…", resourcesSupported: false, surface: null };
    }
    if (agentDescriptorLoad.status !== "READY" || !agentDescriptorLoad.descriptor || !agentDescriptorLoad.observedAt) {
      return {
        status: "BLOCKED" as const,
        reason: agentDescriptorLoad.reason ?? "Refresh this agent’s current controls before sending.",
        resourcesSupported: false,
        surface: null,
      };
    }
    const resourcesSupported = agentDescriptorLoad.descriptor.input_surface.resources;
    const surface = deriveConversationAgentSurface({
      workspaceId,
      conversationId: selectedId ?? "__new_chat__",
      agentBindingId: selectedBinding.agentBindingId,
      descriptor: agentDescriptorLoad.descriptor,
      descriptorObservedAt: agentDescriptorLoad.observedAt,
      enabled: selectedBinding.enabled,
      leadEligible: selectedBinding.leadEligible,
      draft: composerDraft,
      attachments: composerAttachments,
      nativeTokens: extractConversationNativeTokens(
        composerDraft,
        selectedBinding.agentBindingId,
        agentDescriptorLoad.descriptor,
      ),
      selectedOptions: selectedDescriptorOptions,
    }, Date.now());
    return {
      status: surface.status === "READY" ? "READY" as const : "BLOCKED" as const,
      reason: surface.status === "READY" ? null : (surface.blockers[0] ?? "Agent controls are not ready"),
      resourcesSupported,
      surface,
    };
  })();

  const modelPickerView = agentSurface.surface
    ? deriveModelPicker(
        agentSurface.surface,
        agentDescriptorLoad.descriptor,
        { model: activeModelChoice.model, effort: activeModelChoice.effort },
        !operatorReady ? "OFFLINE" : agentDescriptorLoad.status === "LOADING" ? "LOADING" : agentDescriptorLoad.status === "FAILED" ? "ERROR" : "READY",
      )
    : null;

  const effortControl: EffortControlView | null = (() => {
    if (modelPickerView?.state === "READY" && modelPickerView.effort) return modelPickerView.effort;
    const effortOption = agentSurface.surface?.controls?.options.find(option => option.semantic_hint === "EFFORT");
    const schema = effortOption?.value_schema as { enum?: unknown } | null | undefined;
    const values = schema && Array.isArray(schema.enum)
      ? schema.enum.filter((value): value is string => typeof value === "string" && value.length > 0)
      : [];
    if (!effortOption || values.length === 0) return null;
    return {
      optionId: effortOption.option_id,
      values,
      selected: values.includes(activeModelChoice.effort ?? "") ? activeModelChoice.effort : null,
    };
  })();

  return {
    agentDescriptorLoad,
    selectedModelOptions,
    setSelectedModelOptions,
    modelOptionScopeKey,
    activeModelChoice,
    selectedDescriptorOptions,
    agentSurface,
    modelPickerView,
    effortControl,
  };
}
