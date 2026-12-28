import { skipToken, useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";

function computerUnavailable(error: unknown) {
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
    retry: (count, error) => count < 4 && computerUnavailable(error),
    refetchOnWindowFocus: false,
    refetchInterval: ({ state }) => {
      if (state.status !== "success" || !state.data?.data.some(item => item.unavailableReason === "missingAdapter")) return false;
      // Follow initial setup, then slow down while the Computer waits to retry.
      return state.dataUpdateCount < 24 ? 5_000 : 60_000;
    },
  });
}

export function useAgentTeams(nodeId?: string, enabled = true) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent-teams", nodeId ?? "default"],
    queryFn: async () => {
      const client = nodeId
        ? await getTalosClient({ nodeId })
        : await getTalosClient({ service: "server" });
      return client.agentTeams.list(nodeId ? { nodeId } : {});
    },
    enabled,
    retry: false,
    refetchOnWindowFocus: true,
  });
}

export function teamMembers(data: { pages: AppProtocol.AgentListResponse[] } | undefined, team?: AppProtocol.AgentTeam) {
  if (!team || !data) return [];
  return data.pages.flatMap(page => page.data)
    .filter(entry => entry.teamId === team.teamId && entry.agentRef.nodeId === team.nodeId)
    .sort((a, b) => Number(b.role === "leader") - Number(a.role === "leader"));
}

export function useAgents(
  nodeId: string | undefined,
  query = "",
  enabled = true,
  teamId?: string,
) {
  const scope = useProductScope();
  const teamFilter = teamId || undefined;
  return useInfiniteQuery<AppProtocol.AgentListResponse>({
    queryKey: ["talos", scope, "agents", nodeId, query, teamFilter],
    initialPageParam: undefined as string | undefined,
    queryFn: nodeId ? async ({ pageParam }) => {
      const cursor = typeof pageParam === "string" ? pageParam : undefined;
      return (await getTalosClient({ nodeId })).agents.list({ nodeId, teamId: teamFilter, query: query || undefined, cursor, limit: 50 });
    } : skipToken,
    getNextPageParam: page => page.nextCursor ?? undefined,
    retry: false,
    refetchOnWindowFocus: true,
    enabled: Boolean(nodeId) && enabled,
  });
}

export function useAgent(ref?: AppProtocol.AgentRef, enabled = true) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent", ref],
    queryFn: async () => (await getTalosClient({ nodeId: ref!.nodeId })).agents.read({ agentRef: ref! }),
    enabled: Boolean(ref) && enabled,
    refetchInterval: query => computerUnavailable(query.state.error) ? 5_000 : false,
    retry: false,
  });
}

export function useAgentSummary(ref?: AppProtocol.AgentRef) {
  const scope = useProductScope();
  return useQuery({
    queryKey: ["talos", scope, "agent-summary", ref],
    queryFn: async () => {
      const page = await (await getTalosClient({ nodeId: ref!.nodeId })).agents.list({ nodeId: ref!.nodeId, agentId: ref!.agentId, limit: 1 });
      return page.data[0] ?? null;
    },
    enabled: Boolean(ref),
    refetchOnWindowFocus: true,
    retry: false,
  });
}
