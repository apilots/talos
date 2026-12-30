import type { QueryClient } from "@tanstack/react-query";
import { sessionDetailKey } from "@/shared/api/computer-queries";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

export const chatKeys = {
  all: ["talos"] as const,
  models: (connectionKey: string) => [...chatKeys.all, connectionKey, "models"] as const,
  sessions: (connectionKey: string) => [...chatKeys.all, connectionKey, "sessions"] as const,
  projects: (connectionKey: string) => [...chatKeys.all, connectionKey, "projects"] as const,
  session: sessionDetailKey,
  conversation: (scope: string, sessionId: string) => sessionDetailKey(scope, sessionId),
  interrupt: (scope: string, sessionId: string) => [...chatKeys.all, scope, "interrupt", sessionId] as const,
  delegations: (scope: string, sessionId: string, nodeId?: string) =>
    [...chatKeys.all, scope, "delegations", sessionId, ...(nodeId ? [nodeId] : [])] as const,
  subagents: (connectionKey: string, sessionId: string, computerId = sessionRouteComputer(sessionId)) =>
    [...chatKeys.all, connectionKey, "subagents", sessionId, computerId] as const,
  activeTurn: (connectionKey: string, sessionId: string, computerId = sessionRouteComputer(sessionId)) =>
    [...chatKeys.all, connectionKey, "active-turn", sessionId, computerId] as const,
  sessionHistory: (connectionKey: string, sessionId: string, computerId = sessionRouteComputer(sessionId)) =>
    [...chatKeys.all, connectionKey, "session-history", sessionId, computerId] as const,
};

export function useConnectionKey() {
  return useAppStore((state) =>
    connectionScope(state.connection),
  );
}

export function invalidateSessionsQueries(queryClient: QueryClient) {
  return queryClient.invalidateQueries({
    queryKey: chatKeys.all,
    predicate: (query) => query.queryKey.includes("sessions"),
  });
}
