import { useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
import { createUuid } from "@/shared/lib/uuid";
import type { SwarmSession } from "../SwarmProvider";

export function useSwarmBoardQuery(
  { scope, nodeId, sessionId }: SwarmSession,
  task: AppProtocol.SwarmTaskSnapshot,
  page: AppProtocol.SwarmBoardPageRequest,
) {
  return useQuery({
    queryKey: ["talos", scope, "swarm", nodeId, sessionId, task.taskId, task.revision, "board", page],
    queryFn: async () => (await getTalosClient({ nodeId, sessionId })).swarm.listBoard({
      sessionId, taskId: task.taskId, page,
    }),
    retry: false,
    gcTime: 0,
  });
}

type SwarmWrite = { objective: string } | {
  taskId: string;
  expectedRevision: AppProtocol.SwarmRevision;
  action: "confirm" | "cancel";
};

export function useSwarmMutation(session: SwarmSession | undefined) {
  const queryClient = useQueryClient();
  // Keep an ambiguous write retry tied to the original operation.
  const pending = useRef<{ intent: string; id: string } | null>(null);
  const key = ["talos", session?.scope, "swarm", session?.nodeId, session?.sessionId, "list"];
  return useMutation({
    mutationKey: key,
    mutationFn: async (request: SwarmWrite) => {
      if (!session) throw new Error("Swarm is unavailable");
      const { nodeId, sessionId } = session;
      const intent = JSON.stringify([key, request]);
      if (pending.current?.intent !== intent) pending.current = { intent, id: createUuid() };
      const operation = pending.current;
      const clientRequestId = operation.id;
      const { swarm } = await getTalosClient({ nodeId, sessionId });
      const task = "objective" in request
        ? await swarm.start({ sessionId, clientRequestId, ...request })
        : await swarm.decide({ sessionId, decision: { clientRequestId, ...request } });
      if (pending.current === operation) pending.current = null;
      return task;
    },
    // A cancellation can be committed even when the Harness has not confirmed cleanup.
    onSettled: () => queryClient.invalidateQueries({ queryKey: key }),
  });
}
