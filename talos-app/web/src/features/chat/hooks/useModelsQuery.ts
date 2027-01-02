import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useProductScope, useSelectedComputerId } from "@/features/computers";
import { listModels } from "../api";
import { chatKeys } from "./chat-query-keys";

export function useModelsQuery(
  nodeId?: string,
  agentId?: string,
  providerKind?: import("@talos/sdk-core").AppProtocol.AgentProviderKind,
  prewarm?: import("@talos/sdk-core").AppProtocol.ModelPrewarmIntent,
) {
  const selected = useSelectedComputerId();
  const scope = useProductScope();
  const target = nodeId ?? selected;
  const scopedProviderKind = agentId ? undefined : providerKind;
  const scopedPrewarm = agentId ? undefined : prewarm;
  const cache = useQueryClient();
  const queryKey = [...chatKeys.models(JSON.stringify([scope, target])), { agentId, providerKind: scopedProviderKind, prewarm: scopedPrewarm }];
  const catalog = useQuery({
    queryKey,
    // Cancel inactive draft queries so returning to a provider sends its intent again.
    queryFn: (context) => listModels(
      target, agentId, scopedProviderKind, false, scopedPrewarm, scopedPrewarm ? context.signal : undefined,
    ),
    enabled: Boolean(target),
    staleTime: agentId || (scopedProviderKind && scopedProviderKind !== "kernel") ? 0 : 60_000,
  });
  const manual = useMutation({
    mutationKey: [...queryKey, "refresh"],
    mutationFn: async () => {
      await cache.cancelQueries({ queryKey, exact: true });
      return listModels(target, agentId, scopedProviderKind, true);
    },
    onSuccess: (data) => { cache.setQueryData(queryKey, data); },
  });
  return { ...catalog, manualRefresh: {
    run: () => manual.mutate(), pending: manual.isPending, error: manual.error,
  } };
}
