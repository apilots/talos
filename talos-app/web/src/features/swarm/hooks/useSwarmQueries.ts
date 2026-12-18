import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient, type TalosWebClient } from "@/shared/api/client";
import { createUuid } from "@/shared/lib/uuid";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import {
  buildSwarmConfirmPrompt,
  buildSwarmResumePrompt,
  buildSwarmStartPrompt,
  dispatchCoordinatorTurnBestEffort,
} from "../swarmPrompts";

export type SwarmBoardQueryParams = {
  afterSeq?: number | null;
  beforeSeq?: number | null;
  limit?: number | null;
  sender?: string | null;
  recipient?: string | null;
};

const swarmKeys = {
  list: (scope: string, sessionId: string) => ["talos", "swarm", "list", scope, sessionId] as const,
  detail: (scope: string, sessionId: string, swarmId: string) =>
    ["talos", "swarm", "detail", scope, sessionId, swarmId] as const,
  boardRoot: (scope: string, sessionId: string, swarmId: string) =>
    ["talos", "swarm", "board", scope, sessionId, swarmId] as const,
  board: (scope: string, sessionId: string, swarmId: string, params: SwarmBoardQueryParams) =>
    ["talos", "swarm", "board", scope, sessionId, swarmId, params] as const,
};

export function isLiveSwarmStatus(status: AppProtocol.SwarmStatus | undefined): boolean {
  return status === "active" || status === "pendingConfirmation";
}

export function pickPreferredSwarm(
  swarms: ReadonlyArray<AppProtocol.SwarmSummary>,
): AppProtocol.SwarmSummary | undefined {
  return swarms.find((swarm) => isLiveSwarmStatus(swarm.status)) ?? swarms[0];
}

function useSwarmScope() {
  return useAppStore((state) => connectionScope(state.connection));
}

export function useSwarmListQuery(sessionId: string, enabled = true) {
  const scope = useSwarmScope();
  return useQuery({
    queryKey: swarmKeys.list(scope, sessionId),
    queryFn: async () => {
      const client = await getTalosClient({ sessionId, readOnly: true });
      return client.swarms.list({ coordinatorSessionId: sessionId });
    },
    enabled: Boolean(sessionId) && enabled,
    retry: false,
    staleTime: 1500,
    refetchInterval: (query) =>
      enabled && !query.state.error && query.state.data?.swarms.some((swarm) => isLiveSwarmStatus(swarm.status))
        ? 3_000
        : false,
  });
}

export function useSwarmDetailQuery(sessionId: string, swarmId: string | undefined, enabled = true) {
  const scope = useSwarmScope();
  return useQuery({
    queryKey: swarmKeys.detail(scope, sessionId, swarmId ?? ""),
    queryFn: async () => {
      if (!swarmId) throw new Error("Swarm ID is required.");
      const client = await getTalosClient({ sessionId, readOnly: true });
      return client.swarms.get({ coordinatorSessionId: sessionId, swarmId });
    },
    enabled: Boolean(sessionId && swarmId) && enabled,
    retry: false,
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
  params: SwarmBoardQueryParams,
  options: { enabled?: boolean; live?: boolean } = {},
) {
  const scope = useSwarmScope();
  const enabled = Boolean(sessionId && swarmId) && (options.enabled ?? true);
  return useQuery({
    queryKey: swarmKeys.board(scope, sessionId, swarmId ?? "", params),
    queryFn: async () => {
      if (!swarmId) throw new Error("Swarm ID is required.");
      const client = await getTalosClient({ sessionId, readOnly: true });
      return client.swarms.listBoard({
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
    staleTime: 0,
    refetchInterval: (query) => (enabled && options.live && !query.state.error ? 2_500 : false),
  });
}

function useSwarmMutation<TVariables, TData>(
  sessionId: string,
  mutate: (client: TalosWebClient, variables: TVariables) => Promise<TData>,
  getSwarmId: (data: TData) => string,
) {
  const scope = useSwarmScope();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (variables: TVariables) => {
      const client = await getTalosClient({ sessionId });
      return mutate(client, variables);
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
    async (
      client,
      request: Omit<AppProtocol.SwarmStartRequest, "coordinatorSessionId" | "clientRequestId"> & {
        dispatchCoordinatorTurn?: boolean;
      },
    ) => {
      const response = await client.swarms.start({
        coordinatorSessionId: sessionId,
        clientRequestId: `swarm_${createUuid()}`,
        title: request.title ?? null,
        objective: request.objective,
        maxConcurrency: request.maxConcurrency ?? null,
        budget: request.budget ?? null,
      });
      if (request.dispatchCoordinatorTurn !== false) {
        await dispatchCoordinatorTurnBestEffort(
          client,
          sessionId,
          buildSwarmStartPrompt(response.swarm.swarmId, request.objective),
        );
      }
      return response;
    },
    (response) => response.swarm.swarmId,
  );
}

export function useResumeSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    async (client, request: Omit<AppProtocol.SwarmResumeRequest, "coordinatorSessionId"> & { dispatchCoordinatorTurn?: boolean }) => {
      const response = await client.swarms.resume({
        coordinatorSessionId: sessionId,
        swarmId: request.swarmId,
        title: request.title ?? null,
        objective: request.objective,
        maxConcurrency: request.maxConcurrency ?? null,
        budget: request.budget ?? null,
      });
      if (request.dispatchCoordinatorTurn !== false) {
        await dispatchCoordinatorTurnBestEffort(
          client,
          sessionId,
          buildSwarmResumePrompt(
            response.swarm.swarmId,
            request.objective,
            response.standingMembers,
            response.swarm.status,
            response.resumedSeq,
          ),
        );
      }
      return response;
    },
    (response) => response.swarm.swarmId,
  );
}

export function useConfirmSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    async (client, swarmId: string) => {
      const response = await client.swarms.confirm({ coordinatorSessionId: sessionId, swarmId });
      await dispatchCoordinatorTurnBestEffort(
        client,
        sessionId,
        buildSwarmConfirmPrompt(response.swarm.swarmId),
      );
      return response;
    },
    (response) => response.swarm.swarmId,
  );
}

export function useCancelSwarmMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, { swarmId, reason }: { swarmId: string; reason?: string | null }) =>
      client.swarms.cancel({ coordinatorSessionId: sessionId, swarmId, reason: reason ?? null }),
    (response) => response.swarm.swarmId,
  );
}

export function useMessageSwarmMemberMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: Omit<AppProtocol.SwarmMessageMemberRequest, "coordinatorSessionId">) =>
      client.swarms.messageMember({ ...request, coordinatorSessionId: sessionId }),
    (response) => response.swarmId,
  );
}

export function useSwitchSwarmMemberModelMutation(sessionId: string) {
  return useSwarmMutation(
    sessionId,
    (client, request: Omit<AppProtocol.SwarmMemberModelRequest, "coordinatorSessionId">) =>
      client.swarms.switchMemberModel({ ...request, coordinatorSessionId: sessionId }),
    (response) => response.member.swarmId,
  );
}
