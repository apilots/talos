import type { ModelListResponse, ModelSelection, UserPermissionMode } from "@talos/sdk-browser";
import { createPersistStorage } from "@/shared/store/persist-storage";
import { modelInfoForRef, modelSelectionForRef, reasoningLevelForEffort } from "../chat/model-selection";
import type { AgentProviderBrand } from "./AgentProviderLogo";

export interface ProviderDefaults {
  model?: ModelSelection;
  permission?: UserPermissionMode;
}

export function providerDefaultsKey(scope: string, nodeId: string, provider: AgentProviderBrand) {
  return JSON.stringify(["talos", scope, nodeId, "agent-provider-defaults", provider]);
}

export function readProviderDefaults(key: string, catalog?: ModelListResponse): ProviderDefaults {
  if (!catalog) return {};
  let saved: ProviderDefaults;
  try {
    saved = JSON.parse(createPersistStorage().getItem(key) ?? "{}") as ProviderDefaults;
  } catch {
    return {};
  }
  const { model, permission } = saved ?? {};
  const info = modelInfoForRef(catalog.models, model?.modelRef);
  const supported = !model?.reasoningEffort || info?.selection_capabilities.reasoning_efforts.includes(model.reasoningEffort);
  return {
    model: model && info && supported
      ? modelSelectionForRef(catalog.models, model.modelRef, reasoningLevelForEffort(model.reasoningEffort ?? null), catalog.defaultModelSelection)
      : undefined,
    permission: permission && catalog.permissionModes?.includes(permission) ? permission : undefined,
  };
}
