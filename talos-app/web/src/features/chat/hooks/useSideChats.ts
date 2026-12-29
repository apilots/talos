import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { useRef } from "react";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import { createUuid } from "@/shared/lib/uuid";
import type { WorkspaceWindow } from "@/shared/store/workspace-window";
import { useActiveTurnQuery } from "./useChatQueries";
import { chatKeys, useConnectionKey } from "./chat-query-keys";

export function sideChatWindow(sessionId: string, nodeId: string, saved?: { sessionId: string; title: string }): Extract<WorkspaceWindow, { kind: "sideChat" }> {
  return {
    kind: "sideChat", sessionId, nodeId, id: saved?.sessionId ?? createUuid(), draft: !saved, title: saved?.title,
  };
}

export function useSideChats(sessionId: string, nodeId: string, enabled: boolean) {
  const scope = useConnectionKey();
  return useInfiniteQuery({
    queryKey: chatKeys.sideChats(scope, sessionId, nodeId),
    queryFn: async ({ pageParam }) => {
      const client = await getTalosClient({ sessionId, nodeId, readOnly: true });
      const page = await client.sessions.sideChat({ sessionId, action: { type: "list", cursor: pageParam } });
      if (page.type !== "list") throw new Error("Expected a Side chat list.");
      return page;
    },
    enabled: enabled && Boolean(nodeId),
    initialPageParam: null as string | null,
    getNextPageParam: page => page.nextCursor,
    retry: 1, staleTime: 5000,
  });
}

/** A retry after a lost response must use the original admission key. */
function useSideRequest(sessionId: string, nodeId: string, draftKey?: string) {
  const queryClient = useQueryClient();
  const scope = useConnectionKey();
  const previous = useRef<{ body: string; requestId: string } | undefined>(undefined);
  return async (action: { type: "ask"; sideId: string | null; text: string } |
    { type: "startMain"; sideId: string; text: string }) => {
    // Capture the main page's route-scoped keys before navigation can change them.
    const mainQueries = action.type === "startMain"
      ? [chatKeys.activeTurn(scope, sessionId), chatKeys.sessionHistory(scope, sessionId)] : undefined;
    const key = JSON.stringify([scope, nodeId, sessionId, action]);
    // Only a slash command has a persisted composer draft that can survive navigation.
    const saved = draftKey ? useAppStore.getState().composerRequests[draftKey] : previous.current;
    const clientRequestId = saved?.body === key ? saved.requestId : createUuid();
    const pending = { sessionId, body: key, requestId: clientRequestId };
    if (draftKey) useAppStore.getState().saveComposerRequest(draftKey, pending);
    else previous.current = pending;
    const client = await getTalosClient({ sessionId, nodeId });
    const response = await client.sessions.sideChat({
      sessionId, action: { ...action, clientRequestId },
    });
    if (response.type !== "accepted" && response.type !== "shared") throw new Error("Expected an accepted Turn.");
    if ((action.type === "ask") !== (response.type === "accepted") ||
      (response.type === "shared" && response.turn.sessionId !== sessionId)) throw new Error("Unexpected Side chat target.");
    if (previous.current?.requestId === clientRequestId) previous.current = undefined;
    const target = response.turn.sessionId;
    const queries = mainQueries ?? [chatKeys.activeTurn(scope, target, nodeId), chatKeys.sessionHistory(scope, target, nodeId)];
    for (const queryKey of [chatKeys.sideChats(scope, sessionId, nodeId), ...queries]) {
      void queryClient.invalidateQueries({ queryKey });
    }
    return response.turn;
  };
}

export function useSideQuestion(sessionId: string, nodeId: string, sideId?: string, draftKey?: string) {
  const request = useSideRequest(sessionId, nodeId, draftKey);
  return (text: string) => request({ type: "ask", sideId: sideId ?? null, text });
}

export function useStartMain(sessionId: string, nodeId: string, sideId: string) {
  const request = useSideRequest(sessionId, nodeId);
  const streaming = useAppStore(state => state.streams[sessionId]?.isStreaming);
  const parent = useActiveTurnQuery(sessionId, !streaming);
  return {
    idle: !streaming && parent.isSuccess && !parent.data.activeTurn,
    start: (text: string) => request({ type: "startMain", sideId, text }).catch(async error => {
      await parent.refetch();
      throw error;
    }),
  };
}

export async function stopSideChat(sessionId: string, nodeId: string, turn: AppProtocol.AgentTurnRef) {
  const client = await getTalosClient({ sessionId, nodeId });
  await client.sessions.sideChat({ sessionId, action: { type: "stop", turn } });
}
