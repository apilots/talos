import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { CancelSessionActivityRequest, RespondSessionActivityRequest } from "@talos/sdk-core";

import { sessionRouteComputer } from "@/shared/api/session-route";
import { cancelSessionActivity, getSessionActivity, respondSessionActivity } from "../api";
import { chatKeys, useConnectionKey } from "./useChatQueries";

export function useSessionActivityQuery(sessionId: string) {
  const connectionKey = useConnectionKey();
  const computerId = sessionRouteComputer(sessionId);
  return useQuery({
    queryKey: chatKeys.sessionActivity(connectionKey, sessionId, computerId),
    queryFn: () => getSessionActivity(sessionId, computerId),
    enabled: Boolean(sessionId),
    refetchInterval: 2_000,
    retry: false,
  });
}

export function useSessionActivityActions(sessionId: string) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  const queryKey = chatKeys.sessionActivity(connectionKey, sessionId);
  return {
    cancel: async (request: Omit<CancelSessionActivityRequest, "sessionId">) => {
      await cancelSessionActivity({ sessionId, ...request });
      await queryClient.invalidateQueries({ queryKey });
    },
    respond: async (request: Omit<RespondSessionActivityRequest, "sessionId">) => {
      await respondSessionActivity({ sessionId, ...request });
      await queryClient.invalidateQueries({ queryKey });
    },
  };
}
