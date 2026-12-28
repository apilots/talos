import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import {
  agentAllComputersSortKey,
  aggregateAllComputersPage,
  AppProtocol,
  fetchComputerAgentPage,
  TalosApiError,
  type UnavailableComputer,
} from "@talos/sdk-core";
import { useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";

export interface AgentsQueryPage {
  data: AppProtocol.AgentSummary[];
  nextCursor: string | null;
  hasMore?: boolean;
  unavailableComputers?: UnavailableComputer[];
  aggregated?: boolean;
}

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

export function teamMembers(data: { pages: AgentsQueryPage[] } | undefined, team?: AppProtocol.AgentTeam) {
  if (!team || !data) return [];
  return data.pages.flatMap(page => page.data)
    .filter(entry => entry.teamId === team.teamId && entry.agentRef.nodeId === team.nodeId)
    .sort((a, b) => Number(b.role === "leader") - Number(a.role === "leader"));
}

export function useAgents(
  nodeId?: string,
  query = "",
  enabled = true,
  computers?: readonly AppProtocol.NodeInfo[],
  teamId?: string,
) {
  const scope = useProductScope();
  const emptyComputers = !nodeId && computers !== undefined && computers.length === 0;
  const singleEmbeddedId = !nodeId && computers?.length === 1 && computers[0].mode !== "remote"
    ? computers[0].nodeId
    : undefined;
  const aggregationComputers = !nodeId && computers && (computers.length > 1 || computers.some(computer => computer.mode === "remote"))
    ? [...computers]
        .map(({ nodeId: id, displayName, available }) => ({ nodeId: id, displayName, available }))
        .sort((left, right) => left.nodeId.localeCompare(right.nodeId))
    : undefined;
  const teamFilter = teamId || undefined;
  return useInfiniteQuery<AgentsQueryPage>({
    queryKey: nodeId
      ? ["talos", scope, "agents", nodeId, query, teamFilter]
      : ["talos", scope, "agents", nodeId, query, emptyComputers ? [] : singleEmbeddedId ?? aggregationComputers, teamFilter],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) => {
      const cursor = typeof pageParam === "string" ? pageParam : undefined;
      if (nodeId) {
        return (await getTalosClient({ nodeId })).agents.list({ nodeId, teamId: teamFilter, query: query || undefined, cursor, limit: 50 });
      }
      if (emptyComputers) {
        return { data: [], hasMore: false, nextCursor: null, unavailableComputers: [] };
      }
      if (aggregationComputers) {
        const result = await aggregateAllComputersPage({
          computers: aggregationComputers,
          limit: 50,
          cursor,
          fetchComputerPage: async (computer, pageOptions) => {
            const client = await getTalosClient({ nodeId: computer.nodeId });
            return fetchComputerAgentPage(
              (req, signal) => client.agents.list({ ...req, teamId: teamFilter }, signal),
              computer,
              pageOptions,
              query || undefined,
            );
          },
          sortKeyOf: agentAllComputersSortKey,
        });
        return {
          data: result.items.map(entry => entry.item),
          nextCursor: result.nextCursor ?? null,
          unavailableComputers: result.unavailableComputers,
          aggregated: true,
        };
      }
      if (singleEmbeddedId) {
        return (await getTalosClient({ nodeId: singleEmbeddedId })).agents.list({
          nodeId: singleEmbeddedId,
          teamId: teamFilter,
          query: query || undefined,
          cursor,
          limit: 50,
        });
      }
      return (await getTalosClient({ service: "server" })).agents.list({ nodeId, teamId: teamFilter, query: query || undefined, cursor, limit: 50 });
    },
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
