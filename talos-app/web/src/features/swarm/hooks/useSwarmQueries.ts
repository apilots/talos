import { useContext, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { SwarmSource, useSwarmSource, type SwarmDecision } from "../source";
import type { SwarmDataSource, BoardFilters } from "../source";
import type { SwarmStatus, SwarmSummary, SwarmDraft } from "../view";
import { createUuid } from "@/shared/lib/uuid";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

const swarmKeys = {
  list: (scope: string, sessionId: string) => ["talos", "swarm", "list", scope, sessionId] as const,
  detail: (scope: string, sessionId: string, swarmId: string) =>
    ["talos", "swarm", "detail", scope, sessionId, swarmId] as const,
  boardRoot: (scope: string, sessionId: string, swarmId: string) =>
    ["talos", "swarm", "board", scope, sessionId, swarmId] as const,
  board: (scope: string, sessionId: string, swarmId: string, params: BoardFilters) =>
    ["talos", "swarm", "board", scope, sessionId, swarmId, params] as const,
};

export function isLiveSwarmStatus(status: SwarmStatus | undefined): boolean {
  return status === "planning" || status === "active" || status === "pendingConfirmation" || status === "cancelling";
}

export function pickPreferredSwarm(
  swarms: ReadonlyArray<SwarmSummary>,
): SwarmSummary | undefined {
  return swarms.find((swarm) => isLiveSwarmStatus(swarm.status)) ?? swarms[0];
}

function useSwarmScope(source: SwarmDataSource | null) {
  return useAppStore((state) => JSON.stringify([connectionScope(state.connection), source?.nodeId]));
}

export function useSwarmListQuery(sessionId: string, enabled = true) {
  return useScopedSwarmList(useSwarmSource(), sessionId, enabled);
}

export function useScopedSwarmList(client: SwarmDataSource, sessionId: string, enabled: boolean) {
  const scope = useSwarmScope(client);
  return useQuery({
    queryKey: swarmKeys.list(scope, sessionId),
    queryFn: async () => {
      return client.list({ coordinatorSessionId: sessionId });
    },
    enabled: Boolean(sessionId) && enabled,
    retry: false,
    gcTime: 0,
    staleTime: 1500,
    refetchInterval: (query) =>
      enabled && !query.state.error && query.state.data?.swarms.some((swarm) => isLiveSwarmStatus(swarm.status))
        ? 3_000
        : false,
  });
}

export function useSwarmDetailQuery(sessionId: string, swarmId: string | undefined, enabled = true) {
  const client = useSwarmSource();
  const scope = useSwarmScope(client);
  return useQuery({
    queryKey: swarmKeys.detail(scope, sessionId, swarmId ?? ""),
    queryFn: async () => {
      if (!swarmId) throw new Error("Swarm ID is required.");
      return client.get({ coordinatorSessionId: sessionId, swarmId });
    },
    enabled: Boolean(sessionId && swarmId) && enabled,
    retry: false,
    gcTime: 0,
    staleTime: 1500,
    refetchInterval: (query) =>
      enabled && !query.state.error && isLiveSwarmStatus(query.state.data?.swarm.status)
        ? 2_500
        : false,
  });
}

export function useSwarmBoardQuery(
  sessionId: string,
  swarmId: string | undefined,
  params: BoardFilters,
  options: { enabled?: boolean; live?: boolean } = {},
) {
  const client = useSwarmSource();
  const scope = useSwarmScope(client);
  const enabled = Boolean(sessionId && swarmId) && (options.enabled ?? true);
  return useQuery({
    queryKey: swarmKeys.board(scope, sessionId, swarmId ?? "", params),
    queryFn: async () => {
      if (!swarmId) throw new Error("Swarm ID is required.");
      return client.listBoard({
        coordinatorSessionId: sessionId,
        swarmId,
        afterSeq: params.afterSeq ?? null,
        beforeSeq: params.beforeSeq ?? null,
        limit: params.limit ?? null,
        sender: params.sender ?? null,
        recipient: params.recipient ?? null,
      });
    },
    enabled,
    retry: false,
    gcTime: 0,
    staleTime: 0,
    refetchInterval: (query) => (enabled && options.live && !query.state.error ? 2_500 : false),
  });
}

function useSwarmMutation<TVariables, TData>(
  sessionId: string,
  mutate: (client: SwarmDataSource, variables: TVariables, clientRequestId: string) => Promise<TData>,
  getSwarmId: (data: TData) => string,
) {
  const client = useContext(SwarmSource);
  const scope = useSwarmScope(client);
  const queryClient = useQueryClient();
  // Keep an ambiguous write retry tied to the original operation.
  const pending = useRef<{ intent: string; id: string } | null>(null);
  return useMutation({
    mutationFn: async (variables: TVariables) => {
      if (!client) throw new Error("Swarm is unavailable");
      const intent = JSON.stringify([scope, sessionId, variables]);
      if (pending.current?.intent !== intent) pending.current = { intent, id: createUuid() };
      const operation = pending.current;
      const result = await mutate(client, variables, operation.id);
      if (pending.current === operation) pending.current = null;
      return result;
    },
    onSuccess: async (data) => {
      const swarmId = getSwarmId(data);
      await queryClient.invalidateQueries({ queryKey: swarmKeys.list(scope, sessionId) });
      await queryClient.invalidateQueries({ queryKey: swarmKeys.detail(scope, sessionId, swarmId) });
      await queryClient.invalidateQueries({ queryKey: swarmKeys.boardRoot(scope, sessionId, swarmId) });
    },
  });
}

export function useStartSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: SwarmDraft, clientRequestId) => client.start({
      coordinatorSessionId: sessionId,
      clientRequestId,
      title: request.title ?? null,
      objective: request.objective,
      maxConcurrency: request.maxConcurrency ?? null,
      budget: request.budget ?? null,
    }),
    (response) => response.swarm.swarmId,
  );
}

export function useResumeSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: SwarmDraft & { swarmId: string; revision: number }, clientRequestId) =>
      client.resume!({ ...request, clientRequestId, coordinatorSessionId: sessionId }),
    (response) => response.swarm.swarmId,
  );
}

export function useConfirmSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, target: SwarmDecision, clientRequestId) =>
      client.confirm({ ...target, clientRequestId, coordinatorSessionId: sessionId }),
    (response) => response.swarm.swarmId,
  );
}

export function useCancelSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, target: SwarmDecision, clientRequestId) =>
      client.cancel({ ...target, clientRequestId, coordinatorSessionId: sessionId }),
    (response) => response.swarm.swarmId,
  );
}

export function useMessageSwarmMemberMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: Omit<Parameters<NonNullable<SwarmDataSource["messageMember"]>>[0], "coordinatorSessionId" | "clientRequestId">, clientRequestId) =>
      client.messageMember!({ ...request, clientRequestId, coordinatorSessionId: sessionId }),
    (response) => response.swarmId,
  );
}

export function useSwitchSwarmMemberModelMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: Omit<Parameters<NonNullable<SwarmDataSource["switchMemberModel"]>>[0], "coordinatorSessionId" | "clientRequestId">, clientRequestId) =>
      client.switchMemberModel!({ ...request, clientRequestId, coordinatorSessionId: sessionId }),
    (response) => response.member.swarmId,
  );
}
