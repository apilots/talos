import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";

function workerUnavailable(error: unknown) {
  return error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.ServiceUnavailable;
}

export function agentPath(ref: AppProtocol.AgentRef) {
  return `/agents/${encodeURIComponent(ref.nodeId)}/${encodeURIComponent(ref.agentId)}`;
}

export function useAgentProviders(nodeId: string | undefined, online: boolean) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent-providers", nodeId],
    queryFn: async () => (await getTalosClient({ nodeId })).agentProviders.list({ nodeId: nodeId! }),
    enabled: Boolean(nodeId) && online,
    // A Computer can be listed as online before its execution route is ready.
    retry: (count, error) => count < 4 && workerUnavailable(error),
    refetchOnWindowFocus: false,
    refetchInterval: ({ state }) => {
      if (state.status !== "success" || !state.data?.data.some(item => item.unavailableReason === "missingAdapter")) return false;
      // Follow initial setup, then slow down while the Worker waits to retry.
      return state.dataUpdateCount < 24 ? 5_000 : 60_000;
    },
  });
}

export function useAgents(nodeId?: string, query = "", enabled = true) {
  const scope = useProductScope();
  return useInfiniteQuery({
    queryKey: ["talos", scope, "agents", nodeId, query],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) => (await getTalosClient({ service: "server" })).agents.list({ nodeId, query: query || undefined, cursor: pageParam, limit: 50 }),
    getNextPageParam: page => page.nextCursor ?? undefined,
    retry: false,
    refetchOnWindowFocus: true,
    enabled,
  });
}

export function useAgent(ref?: AppProtocol.AgentRef, enabled = true) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent", ref],
    queryFn: async () => (await getTalosClient({ service: "server" })).agents.read({ agentRef: ref! }),
    enabled: Boolean(ref) && enabled,
    refetchInterval: query => workerUnavailable(query.state.error) ? 5_000 : false,
    retry: false,
  });
}

export function useAgentSummary(ref?: AppProtocol.AgentRef) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent-summary", ref],
    queryFn: async () => {
      const page = await (await getTalosClient({ service: "server" })).agents.list({ nodeId: ref!.nodeId, agentId: ref!.agentId, limit: 1 });
      return page.data[0] ?? null;
    },
    enabled: Boolean(ref),
    refetchOnWindowFocus: true,
    retry: false,
  });
}
