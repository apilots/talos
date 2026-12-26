import type {
  ModelInfo,
  ModelListResponse,
  ModelRef,
  ModelSelection,
  ReasoningEffort,
  UserPermissionMode,
} from "@talos/sdk-browser";

import type { TFunction } from "i18next";
import type { ReasoningLevel } from "@/shared/types/ui";

export type SupportedAttachmentKind = "image" | "file";

export function hasPermissionChoice(modes?: UserPermissionMode[], defaultMode?: UserPermissionMode) {
  return modes?.some(mode => mode !== defaultMode) ?? Boolean(defaultMode);
}

export function confirmPermissionMode(mode: UserPermissionMode | undefined, t: TFunction<"chat">, providerDefault = false) {
  return mode !== "fullAccess" || window.confirm(t(providerDefault ? "providerFullAccessConfirmation" : "fullAccessConfirmation"));
}

export function agentModelSelection(catalog?: ModelListResponse, saved?: ModelSelection) {
  const fallback = catalog?.defaultModelSelection;
  if (!fallback) return saved?.agentOptions ? saved : undefined;
  if (!fallback.agentOptions) return undefined;
  if (!saved?.agentOptions || saved.modelRef.provider !== fallback.modelRef.provider) return fallback;
  if (!saved.modelRef.id && fallback.modelRef.id) {
    if (saved.reasoningEffort === null && Object.keys(saved.agentOptions).length === 0) return fallback;
    return { ...saved, modelRef: fallback.modelRef };
  }
  return saved;
}

export interface ComposerModelOption {
  id: string;
  name: string;
  provider: string;
  providerName?: string;
  customProvider?: boolean;
  reasoningEffort?: ReasoningEffort;
  reasoningReset?: ModelInfo["reasoning_reset"];
  selectionCapabilities?: ModelInfo["selection_capabilities"];
}

export function supportedAttachmentKinds(
  input: ModelInfo["input"] | undefined,
): SupportedAttachmentKind[] | undefined {
  // A missing catalog cannot tell us whether the model rejects attachments.
  if (!input?.length) return undefined;
  return input.filter(
    (kind): kind is SupportedAttachmentKind => kind === "image" || kind === "file",
  );
}

function reasoningLevelToEffort(level: ReasoningLevel): ReasoningEffort | null {
  if (level === "none") {
    return null;
  }
  return level === "extra_high" ? "xhigh" : level;
}

export function reasoningLevelForEffort(effort: ReasoningEffort | null): ReasoningLevel {
  if (effort === null) {
    return "none";
  }
  return effort === "xhigh" ? "extra_high" : effort;
}

export function modelRefKey(modelRef: ModelRef): string {
  return `${modelRef.provider}:${modelRef.id}`;
}

export function modelRefForKey(key: string | undefined): ModelRef | undefined {
  if (!key) {
    return undefined;
  }
  const separator = key.indexOf(":");
  if (separator <= 0 || separator === key.length - 1) {
    return undefined;
  }
  return { provider: key.slice(0, separator), id: key.slice(separator + 1) };
}

export function modelInfoForRef(
  models: ModelInfo[] | undefined,
  modelRef: ModelRef | undefined,
): ModelInfo | undefined {
  if (!modelRef) {
    return undefined;
  }
  return models?.find(
    (entry) => entry.provider === modelRef.provider && entry.id === modelRef.id,
  );
}

export function modelPickerOptions(models: ModelInfo[] | undefined): ComposerModelOption[] {
  return (models ?? []).map((model) => ({
    id: modelRefKey({ provider: model.provider, id: model.id }),
    name: model.name,
    provider: model.provider,
    providerName: model.provider_name ?? model.provider,
    customProvider: model.provider_name != null,
    reasoningEffort: model.reasoning_effort,
    reasoningReset: model.reasoning_reset,
    selectionCapabilities: model.selection_capabilities,
  }));
}

export function modelSelectionForRef(
  models: ModelInfo[] | undefined,
  modelRef: ModelRef | undefined,
  reasoningLevel?: ReasoningLevel,
  defaults?: ModelSelection,
): ModelSelection | undefined {
  const model = modelInfoForRef(models, modelRef);
  if (!model) {
    return undefined;
  }
  const capabilities = model.selection_capabilities;
  const reasoningEffort = capabilities.reasoning !== "none"
    ? reasoningLevel === undefined
      ? capabilities.default_reasoning_effort
      : reasoningLevelToEffort(reasoningLevel)
    : null;
  return {
    modelRef: { provider: model.provider, id: model.id },
    reasoningEffort,
    ...(defaults?.agentOptions && { agentOptions: {} }),
  };
}

export function reasoningLevelForModel(
  models: ModelInfo[] | undefined,
  modelRef: ModelRef | undefined,
): ReasoningLevel {
  const model = modelInfoForRef(models, modelRef);
  return reasoningLevelForEffort(model?.selection_capabilities.default_reasoning_effort ?? null);
}
