import { useInfiniteQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { useAppStore } from "@/shared/store/app-store";
import type { ChatRenderBlock, ChatTimelineItem } from "@/shared/types/ui";
import { chatKeys, useActiveTurnQuery, useConnectionKey, useSessionHistoryQuery } from "./useChatQueries";
import { useChatSessionTimelineLifecycle } from "./useChatSessionTimelineLifecycle";
import type { useSessionMessageQueue } from "./useSessionMessageQueue";
import { historySettlesTurn } from "../timeline-recovery";
import { useSessionBlocks } from "./useSessionBlocks";

type Subagent = AppProtocol.SessionSubagent;

export function isActiveSubagent(agent: Subagent) {
  return ["running", "waitingUserAction", "cancelling"].includes(agent.status);
}

function useSubagentPages(sessionId: string, mode: "list" | "check" | false) {
  const observe = mode === "list";
  const scope = useConnectionKey();
  const computerId = sessionRouteComputer(sessionId);
  const streaming = useAppStore(state => observe && state.streams[sessionId]?.isStreaming);
  return useInfiniteQuery({
    queryKey: chatKeys.subagents(scope, sessionId, computerId),
    queryFn: async ({ pageParam }) => {
      const client = await getTalosClient({ sessionId, readOnly: true });
      return client.sessions.subagents({ sessionId, cursor: pageParam, limit: 32 });
    },
    initialPageParam: null as string | null,
    getNextPageParam: page => page.nextCursor,
    enabled: Boolean(mode),
    retry: false,
    staleTime: 1500,
    refetchInterval: query => observe && !query.state.error &&
      (streaming || query.state.data?.pages.some(page => page.data.some(isActiveSubagent))) ? 3000 : false,
  });
}

export function useSubagents(sessionId: string, visible: boolean) {
  const query = useSubagentPages(sessionId, visible && "list");
  const pages = visible ? query.data?.pages : undefined;
  const agents = useMemo(() => {
    const entries = new Map<string, Subagent>();
    for (const page of pages ?? []) {
      for (const agent of page.data) entries.set(agent.subagent.sessionId, agent);
    }
    return [...entries.values()];
  }, [pages]);
  return { query, agents };
}

const collaboration = new Set(["spawn_agent", "wait_agent", "send_message", "list_agents", "interrupt_agent", "followup_task"]);
function routine(item: ChatTimelineItem | ChatRenderBlock) {
  if (item.kind !== "tool_call" && item.kind !== "tool") return false;
  if (item.kind === "tool_call" ? item.isError || item.status === "failed" || item.status === "waitingForInput"
    : item.status === "error" || item.status === "waiting_dynamic_input") return false;
  return collaboration.has(item.toolName) || Boolean(item.contentItems?.some(part => part.type === "subagent_result"));
}

/** Filter only the conversation projection. Tracing and canonical events retain every call. */
function conversationWithoutDelegation(blocks: ChatRenderBlock[]) {
  return blocks.flatMap((block): ChatRenderBlock[] => {
    if (block.kind !== "timeline") return routine(block) ? [] : [block];
    const items = block.items.filter(item => !routine(item));
    if (items.length === block.items.length) return [block];
    return items.length || block.error ? [{ ...block, items }] : [];
  });
}

export function useConversationBlocks(sessionId: string, blocks: ChatRenderBlock[], supported: boolean) {
  const filtered = useMemo(() => {
    const delegated = supported && blocks.some(block =>
      block.kind === "timeline" ? block.items.some(routine) : routine(block));
    return delegated ? conversationWithoutDelegation(blocks) : blocks;
  }, [blocks, supported]);
  const query = useSubagentPages(sessionId, filtered !== blocks && "check");
  return query.isError ? blocks : filtered;
}

/** Only owner-controlled Side chats provide a queue. */
export function useChildTranscript(sessionId: string, computerId: string, messageQueue?: ReturnType<typeof useSessionMessageQueue>) {
  const streamState = useAppStore(state => state.streams[sessionId]);
  const history = useSessionHistoryQuery(sessionId, true, computerId);
  const active = useActiveTurnQuery(sessionId, true, computerId);
  const { retryTimeline, remoteActiveTurn } = useChatSessionTimelineLifecycle({
    sessionId, messageQueue, observerComputerId: computerId, sessionAvailable: true, streamState,
    sessionHistoryQuery: history, activeTurnQuery: active,
  });
  const { blocks } = useSessionBlocks({ sessionId, streamState, sessionHistory: history.data });
  const observedTurnId = streamState?.isStreaming && !historySettlesTurn(history.data, streamState.activeTurnId)
    ? streamState.activeTurnId : remoteActiveTurn?.identity.turnId;
  return { blocks, history, active, observedTurnId, retryTimeline, disconnected: streamState?.showReconnectControls };
}
