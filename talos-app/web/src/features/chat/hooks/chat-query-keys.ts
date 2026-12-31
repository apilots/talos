import type { QueryClient } from "@tanstack/react-query";
import { sessionDetailKey } from "@/shared/api/computer-queries";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { workspaceOwnerKey } from "@/shared/store/workspace-state";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

export const chatKeys = {
  all: ["talos"] as const,
  models: (connectionKey: string) => [...chatKeys.all, connectionKey, "models"] as const,
  sessions: (connectionKey: string) => [...chatKeys.all, connectionKey, "sessions"] as const,
  projects: (connectionKey: string) => [...chatKeys.all, connectionKey, "projects"] as const,
  session: sessionDetailKey,
  conversation: (scope: string, sessionId: string) => sessionDetailKey(scope, sessionId),
  sideChats: (connectionKey: string, sessionId: string, nodeId?: string) =>
    [...chatKeys.all, connectionKey, "side-chats", sessionId, ...(nodeId ? [nodeId] : [])] as const,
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

/** A clear can finish after navigation, or arrive through remote timeline recovery. */
export function resetSideChats(client: QueryClient, scope: string, sessionId: string, nodeId?: string) {
  const owner = workspaceOwnerKey({ scope, context: { kind: "session", sessionId } });
  const store = useAppStore.getState();
  for (const tab of store.workspaceSnapshots[owner]?.workspaceWindows ?? []) {
    if (tab.kind !== "sideChat" || tab.draft || (nodeId && tab.nodeId !== nodeId)) continue;
    client.removeQueries({ queryKey: chatKeys.sessionHistory(scope, tab.id, tab.nodeId) });
    client.removeQueries({ queryKey: chatKeys.activeTurn(scope, tab.id, tab.nodeId) });
  }
  store.closeSideChats(owner, nodeId);
  void client.invalidateQueries({ queryKey: chatKeys.sideChats(scope, sessionId, nodeId) });
}

export function invalidateSessionsQueries(queryClient: QueryClient) {
  return queryClient.invalidateQueries({
    queryKey: chatKeys.all,
    predicate: (query) => query.queryKey.includes("sessions"),
  });
}
