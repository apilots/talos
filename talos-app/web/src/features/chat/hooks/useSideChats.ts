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
import { chatKeys, useConnectionKey } from "./chat-query-keys";

export function sideChatWindow(sessionId: string, nodeId: string, saved?: { sessionId: string; title: string }): Extract<WorkspaceWindow, { kind: "sideChat" }> {
  return {
    kind: "sideChat", sessionId, nodeId, id: saved?.sessionId ?? createUuid(), draft: !saved, title: saved?.title,
  };
}

type SideEntry = AppProtocol.SideChatInfo & Pick<AppProtocol.SessionSubagent, "modelSelection" | "status"> & { sessionId: string };
type SidePage = { data: SideEntry[]; nextCursor: string | null };

export function useSideChats(sessionId: string, nodeId: string, enabled: boolean) {
  const scope = useConnectionKey();
  return useInfiniteQuery({
    queryKey: chatKeys.sideChats(scope, sessionId, nodeId),
    queryFn: async ({ pageParam }) => {
      const client = await getTalosClient({ sessionId, nodeId, readOnly: true });
      const page = await client.sessions.subagents({ sessionId, cursor: pageParam, limit: 32, sides: true });
      return {
        nextCursor: page.nextCursor,
        data: page.data.map(({ subagent, side, status, modelSelection }) => {
          if (!side) throw new Error("Expected an owner-created child.");
          return { ...side, sessionId: subagent.sessionId, status, modelSelection };
        }),
      };
    },
    enabled: enabled && Boolean(nodeId),
    initialPageParam: null as string | null,
    getNextPageParam: page => page.nextCursor,
    retry: 1, staleTime: 5000,
  });
}

/** A retry after a lost response must use the original admission key. */
export function useSideQuestion(sessionId: string, nodeId: string, sideId?: string, draftKey?: string) {
  const queryClient = useQueryClient();
  const { t } = useTranslation("chat");
  const scope = useConnectionKey();
  const previous = useRef<{ body: string; requestId: string } | undefined>(undefined);
  return async (text: string, options?: SendTextOptions) => {
    const question = {
      sessionId, sideId: sideId ?? null, input: buildQueuedInput(text, options),
      modelSelection: options?.modelSelection, userPermissionMode: options?.userPermissionMode,
    };
    const inherited = !sideId
      ? queryClient.getQueryData<SessionDetail>(chatKeys.session(scope, sessionId))?.session : undefined;
    const key = JSON.stringify([scope, nodeId, question]);
    // Only a slash command has a persisted composer draft that can survive navigation.
    const saved = draftKey ? useAppStore.getState().composerRequests[draftKey] : previous.current;
    const clientRequestId = saved?.body === key ? saved.requestId : createUuid();
    const pending = { sessionId, body: key, requestId: clientRequestId };
    if (draftKey) useAppStore.getState().saveComposerRequest(draftKey, pending);
    else previous.current = pending;
    const client = await getTalosClient({ sessionId, nodeId });
    const turn = await client.sessions.sideChat({ ...question, clientRequestId });
    const target = turn.sessionId;
    if (!target || !turn.turnId || (sideId ? target !== sideId : target === sessionId)) throw new Error("Unexpected Side chat target.");
    if (previous.current?.requestId === clientRequestId) previous.current = undefined;
    const listKey = chatKeys.sideChats(scope, sessionId, nodeId);
    const modelSelection = question.modelSelection ?? inherited?.modelSelection;
    const effectiveMode = question.userPermissionMode ?? inherited?.effectiveMode ?? inherited?.configuredDefaultMode;
    // A draft remounts under its saved ID before the list refresh completes.
    queryClient.setQueryData<InfiniteData<SidePage>>(listKey, current => {
      if (!current) return current;
      const known = current.pages.some(page => page.data.some(side => side.sessionId === target));
      return { ...current, pages: current.pages.map((page, index) => {
        if (!known && !index && !sideId && modelSelection && effectiveMode) {
          const side: SideEntry = { sessionId: target,
            title: question.input.content.find(part => part.type === "text")?.text.trim().slice(0, 64) || t("sideChat.title"), effectiveMode,
            modelSelection, status: "running" };
          return { ...page, data: [side, ...page.data] };
        }
        return { ...page, data: page.data.map(side => side.sessionId === target ? { ...side, modelSelection: modelSelection ?? side.modelSelection, effectiveMode: effectiveMode ?? side.effectiveMode } : side) };
      }) };
    });
    const queries = [chatKeys.activeTurn(scope, target, nodeId), chatKeys.sessionHistory(scope, target, nodeId)];
    for (const queryKey of [listKey, ...queries]) {
      void queryClient.invalidateQueries({ queryKey });
    }
    return turn;
  };
}
