import { useState } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { AgentProviderSelect, useAgentProviders, type AgentProviderBrand } from "@/features/agents";
import { useModelsQuery } from "@/features/chat";

export function useSessionProviderDraft(
  nodeId: string | undefined,
  agentId: string | undefined,
  restoredProviderKind: AppProtocol.AgentProviderKind | null | undefined,
  enabled: boolean,
  online: boolean,
  onChange: () => void,
) {
  const [provider, setProvider] = useState<AgentProviderBrand>(
    () => (enabled && restoredProviderKind ? restoredProviderKind : undefined) ?? "kernel",
  );
  const providerKind = enabled ? provider : undefined;
  const providers = useAgentProviders(nodeId, enabled && online);
  const catalog = useModelsQuery(nodeId, agentId, agentId ? undefined : providerKind);
  const requiresProbe = Boolean(providerKind && providerKind !== "kernel");
  return {
    providerKind,
    catalog,
    providerError: enabled && online ? providers.error ?? (requiresProbe ? catalog.error : null) : null,
    providerReady: !requiresProbe || Boolean(
      providers.data?.data.some(item => item.providerKind === provider && item.available) &&
      catalog.data && !catalog.isError
    ),
    providerPicker: enabled ? <AgentProviderSelect
      value={provider}
      providers={providers.data?.data}
      availableOnly
      className="h-7 w-auto max-w-full gap-1 rounded-full border-transparent bg-transparent px-2 text-xs font-medium text-ink/70 enabled:hover:bg-hover"
      disabled={!online || !providers.isSuccess}
      onChange={(kind) => {
        onChange();
        setProvider(kind);
      }}
    /> : undefined,
  };
}
