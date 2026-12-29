import { type InfiniteData, useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { useRef } from "react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-browser";
import type { SessionDetail } from "@/shared/api/computer-queries";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import { createUuid } from "@/shared/lib/uuid";
import type { WorkspaceWindow } from "@/shared/store/workspace-window";
import { buildQueuedInput, type SendTextOptions } from "../session-input";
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
  const { t } = useTranslation("chat");
  const scope = useConnectionKey();
  const previous = useRef<{ body: string; requestId: string } | undefined>(undefined);
  return async (action: Omit<Extract<AppProtocol.SideChatAction, { type: "ask" }>, "clientRequestId"> |
    { type: "startMain"; sideId: string; text: string }) => {
    // Capture the main page's route-scoped keys before navigation can change them.
    const mainQueries = action.type === "startMain"
      ? [chatKeys.activeTurn(scope, sessionId), chatKeys.sessionHistory(scope, sessionId)] : undefined;
    const inherited = action.type === "ask" && !action.sideId
      ? queryClient.getQueryData<SessionDetail>(chatKeys.session(scope, sessionId))?.session : undefined;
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
    const listKey = chatKeys.sideChats(scope, sessionId, nodeId);
    if (action.type === "ask") {
      const modelSelection = action.modelSelection ?? inherited?.modelSelection;
      const effectiveMode = action.userPermissionMode ?? inherited?.effectiveMode ?? inherited?.configuredDefaultMode;
      // A draft remounts under its saved ID before the list refresh completes.
      type Page = Extract<AppProtocol.SessionSideChatResponse, { type: "list" }>;
      queryClient.setQueryData<InfiniteData<Page>>(listKey, current => {
        if (!current) return current;
        const known = current.pages.some(page => page.data.some(side => side.sessionId === target));
        return { ...current, pages: current.pages.map((page, index) => {
          if (!known && !index && !action.sideId && modelSelection && effectiveMode) {
            const side: AppProtocol.SideChatInfo = { sessionId: target,
              title: action.input.content.find(part => part.type === "text")?.text.trim().slice(0, 64) || t("sideChat.title"), effectiveMode,
              modelSelection, status: "running", lastActivity: Date.now() };
            return { ...page, data: [side, ...page.data] };
          }
          return { ...page, data: page.data.map(side => side.sessionId === target ? { ...side, modelSelection: modelSelection ?? side.modelSelection, effectiveMode: effectiveMode ?? side.effectiveMode } : side) };
        }) };
      });
    }
    const queries = mainQueries ?? [chatKeys.activeTurn(scope, target, nodeId), chatKeys.sessionHistory(scope, target, nodeId)];
    for (const queryKey of [listKey, ...queries]) {
      void queryClient.invalidateQueries({ queryKey });
    }
    return response.turn;
  };
}

export function useSideQuestion(sessionId: string, nodeId: string, sideId?: string, draftKey?: string) {
  const request = useSideRequest(sessionId, nodeId, draftKey);
  return (text: string, options?: SendTextOptions) => request({
    type: "ask", sideId: sideId ?? null, input: buildQueuedInput(text, options),
    modelSelection: options?.modelSelection, userPermissionMode: options?.userPermissionMode,
  });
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
