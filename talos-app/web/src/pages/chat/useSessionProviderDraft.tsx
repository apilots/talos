import { useCallback, useEffect, useRef, useState } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { AgentProviderSelect, useAgentProviders, type AgentProviderBrand } from "@/features/agents";
import { listModels, useModelsQuery } from "@/features/chat";

export function useSessionProviderDraft(
  nodeId: string | undefined,
  agentId: string | undefined,
  restoredProviderKind: AppProtocol.AgentProviderKind | null | undefined,
  enabled: boolean,
  online: boolean,
  onChange: () => void,
  projectBound = false,
) {
  const [provider, setProvider] = useState<AgentProviderBrand>(
    () => (enabled && restoredProviderKind ? restoredProviderKind : undefined) ?? "kernel",
  );
  const providerKind = enabled ? provider : undefined;
  const providers = useAgentProviders(nodeId, enabled && online);
  const canPrewarm = Boolean(enabled && online && !agentId && !projectBound && nodeId);
  const prewarmIntent: AppProtocol.ModelPrewarmIntent | undefined =
    canPrewarm && providerKind && providerKind !== "kernel" ? "draft" : undefined;
  const catalog = useModelsQuery(nodeId, agentId, agentId ? undefined : providerKind, prewarmIntent);
  const submittedRef = useRef(false);
  const markSubmitted = useCallback((submitted: boolean) => {
    submittedRef.current = submitted;
  }, []);
  const activeDraftRef = useRef<{ nodeId?: string; provider?: AgentProviderBrand }>({});
  activeDraftRef.current = { nodeId: canPrewarm ? nodeId : undefined, provider: providerKind };
  useEffect(() => {
    const activeNode = canPrewarm ? nodeId : undefined;
    return () => {
      if (
        !submittedRef.current &&
        activeNode &&
        activeDraftRef.current.provider &&
        activeDraftRef.current.provider !== "kernel"
      ) {
        void listModels(activeNode, undefined, undefined, false, "leave").catch(() => undefined);
      }
    };
  }, [canPrewarm, nodeId]);
  const requiresProbe = Boolean(providerKind && providerKind !== "kernel");
  return {
    providerKind,
    catalog,
    markSubmitted,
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
        if (canPrewarm && nodeId && provider !== "kernel" && kind === "kernel") {
          void listModels(nodeId, undefined, undefined, false, "leave").catch(() => undefined);
        }
        onChange();
        setProvider(kind);
      }}
    /> : undefined,
  };
}
