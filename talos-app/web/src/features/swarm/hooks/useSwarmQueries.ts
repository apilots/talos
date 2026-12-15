import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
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
      return client.swarms.get({ swarmId });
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

export function useInvalidateSwarm(sessionId: string) {
  const scope = useSwarmScope();
  const queryClient = useQueryClient();
  return async (swarmId?: string) => {
    await queryClient.invalidateQueries({ queryKey: swarmKeys.list(scope, sessionId) });
    if (swarmId) {
      await queryClient.invalidateQueries({ queryKey: swarmKeys.detail(scope, sessionId, swarmId) });
      await queryClient.invalidateQueries({ queryKey: swarmKeys.boardRoot(scope, sessionId, swarmId) });
    }
  };
}

export function useStartSwarmMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async (
      request: Omit<AppProtocol.SwarmStartRequest, "coordinatorSessionId" | "clientRequestId"> & {
        clientRequestId?: string;
        dispatchCoordinatorTurn?: boolean;
      },
    ) => {
      const client = await getTalosClient({ sessionId });
      const clientRequestId =
        request.clientRequestId ??
        (typeof globalThis.crypto?.randomUUID === "function"
          ? `swarm_${globalThis.crypto.randomUUID()}`
          : `swarm_${Date.now()}_${Math.random().toString(36).slice(2)}`);
      const response = await client.swarms.start({
        coordinatorSessionId: sessionId,
        clientRequestId,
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
    onSuccess: async (response) => {
      await invalidate(response.swarm.swarmId);
    },
  });
}

export function useResumeSwarmMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async (request: AppProtocol.SwarmResumeRequest & { dispatchCoordinatorTurn?: boolean }) => {
      const client = await getTalosClient({ sessionId });
      const response = await client.swarms.resume({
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
    onSuccess: async (response) => {
      await invalidate(response.swarm.swarmId);
    },
  });
}

export function useConfirmSwarmMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async (input: string | { swarmId: string; dispatchCoordinatorTurn?: boolean }) => {
      const swarmId = typeof input === "string" ? input : input.swarmId;
      const dispatch = typeof input === "string" ? true : input.dispatchCoordinatorTurn !== false;
      const client = await getTalosClient({ sessionId });
      const response = await client.swarms.confirm({ swarmId });
      if (dispatch) {
        await dispatchCoordinatorTurnBestEffort(
          client,
          sessionId,
          buildSwarmConfirmPrompt(response.swarm.swarmId),
        );
      }
      return response;
    },
    onSuccess: async (response) => {
      await invalidate(response.swarm.swarmId);
    },
  });
}

export function useCancelSwarmMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async ({ swarmId, reason }: { swarmId: string; reason?: string | null }) => {
      const client = await getTalosClient({ sessionId });
      return client.swarms.cancel({ swarmId, reason: reason ?? null });
    },
    onSuccess: async (response) => {
      await invalidate(response.swarm.swarmId);
    },
  });
}

export function useMessageSwarmMemberMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async (request: AppProtocol.SwarmMessageMemberRequest) => {
      const client = await getTalosClient({ sessionId });
      return client.swarms.messageMember(request);
    },
    onSuccess: async (response) => {
      await invalidate(response.swarmId);
    },
  });
}

export function useSwitchSwarmMemberModelMutation(sessionId: string) {
  const invalidate = useInvalidateSwarm(sessionId);
  return useMutation({
    mutationFn: async (request: AppProtocol.SwarmMemberModelRequest) => {
      const client = await getTalosClient({ sessionId });
      return client.swarms.switchMemberModel(request);
    },
    onSuccess: async (response) => {
      await invalidate(response.member.swarmId);
    },
  });
}
