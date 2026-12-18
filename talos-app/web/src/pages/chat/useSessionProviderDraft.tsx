import { useState } from "react";
import { AgentProviderSelect, useAgentProviders, type AgentProviderBrand } from "@/features/agents";
import { useModelsQuery } from "@/features/chat";

export function useSessionProviderDraft(
  nodeId: string | undefined,
  agentId: string | undefined,
  restoredAgentId: string | null | undefined,
  enabled: boolean,
  online: boolean,
  onChange: () => void,
) {
  const [provider, setProvider] = useState<AgentProviderBrand>(() => {
    const kind = restoredAgentId?.match(/^session-provider-(codex|antigravity|pi|claude)$/)?.[1];
    return (enabled ? kind as AgentProviderBrand | undefined : undefined) ?? "kernel";
  });
  // The Worker registers these IDs as immutable ordinary Session routes.
  const providerAgentId = enabled && provider !== "kernel" ? `session-provider-${provider}` : undefined;
  const providers = useAgentProviders(nodeId, enabled && online);
  const catalog = useModelsQuery(nodeId, agentId ?? providerAgentId);
  return {
    providerAgentId,
    catalog,
    providerError: enabled && online ? providers.error ?? (providerAgentId ? catalog.error : null) : null,
    providerReady: !providerAgentId || Boolean(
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
