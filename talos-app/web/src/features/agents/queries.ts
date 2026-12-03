import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";

export function agentPath(ref: AppProtocol.AgentRef, sessionId?: string) {
  const path = `/agents/${encodeURIComponent(ref.nodeId)}/${encodeURIComponent(ref.agentId)}`;
  return sessionId ? `${path}?${new URLSearchParams({ computerId: ref.nodeId, sessionId })}` : path;
}

export function useAgents(nodeId?: string, query = "", enabled = true) {
  const scope = useProductScope();
  return useInfiniteQuery({
    queryKey: ["talos", scope, "agents", nodeId, query],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) => (await getTalosClient({ service: "server" })).agents.list({ nodeId, query: query || undefined, cursor: pageParam, limit: 50 }),
    getNextPageParam: page => page.nextCursor ?? undefined,
    retry: false,
    refetchInterval: 5_000,
    enabled,
  });
}

export function useAgent(ref?: AppProtocol.AgentRef, enabled = true) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent", ref],
    queryFn: async () => (await getTalosClient({ service: "server" })).agents.read({ agentRef: ref! }),
    enabled: Boolean(ref) && enabled,
    refetchInterval: query => query.state.error instanceof TalosApiError && query.state.error.code === AppProtocol.ErrorCode.ServiceUnavailable ? 5_000 : false,
    retry: false,
  });
}

export function useAgentProviders(nodeId?: string, enabled = true) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent-providers", nodeId],
    queryFn: async () => (await getTalosClient({ service: "server" })).agents.providers({ nodeId: nodeId! }),
    enabled: Boolean(nodeId) && enabled,
    staleTime: 60_000,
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
    refetchInterval: 5_000,
    retry: false,
  });
}
