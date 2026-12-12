import { useInfiniteQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { useAppStore } from "@/shared/store/app-store";
import type { ChatRenderBlock, ChatTimelineItem } from "@/shared/types/ui";
import { chatKeys, useActiveTurnQuery, useConnectionKey, useSessionHistoryQuery } from "./useChatQueries";
import { useChatSessionTimelineLifecycle } from "./useChatSessionTimelineLifecycle";
import { useSessionBlocks } from "./useSessionBlocks";

type Subagent = AppProtocol.SessionSubagent;

export function isActiveSubagent(agent: Subagent) {
  return ["running", "waitingUserAction", "cancelling"].includes(agent.status);
}

export function useSubagents(sessionId: string, enabled: boolean, observe = false) {
  const scope = useConnectionKey();
  const computerId = sessionRouteComputer(sessionId);
  const streaming = useAppStore(state => observe && state.streams[sessionId]?.isStreaming);
  const query = useInfiniteQuery({
    queryKey: chatKeys.subagents(scope, sessionId, computerId),
    queryFn: async ({ pageParam }) => {
      const client = await getTalosClient({ sessionId, readOnly: true });
      return client.sessions.subagents({ sessionId, cursor: pageParam, limit: 32 });
    },
    initialPageParam: null as string | null,
    getNextPageParam: page => page.nextCursor,
    enabled,
    retry: false,
    staleTime: 1500,
    refetchInterval: query => observe && !query.state.error &&
      (streaming || query.state.data?.pages.some(page => page.data.some(isActiveSubagent))) ? 3000 : false,
  });
  const agents = useMemo(() => {
    const entries = new Map<string, Subagent>();
    for (const page of query.data?.pages ?? []) {
      for (const agent of page.data) entries.set(agent.subagent.sessionId, agent);
    }
    return [...entries.values()];
  }, [query.data]);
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
  const filtered = useMemo(() => conversationWithoutDelegation(blocks), [blocks]);
  const delegated = filtered.length !== blocks.length || filtered.some((block, index) => block !== blocks[index]);
  const { query } = useSubagents(sessionId, supported && delegated);
  return supported && delegated && !query.isError ? filtered : blocks;
}

/** Observe a child on the root's computer without creating a queue, composer or command controller. */
export function useChildTranscript(sessionId: string, computerId: string) {
  const streamState = useAppStore(state => state.streams[sessionId]);
  const history = useSessionHistoryQuery(sessionId, true, computerId);
  const active = useActiveTurnQuery(sessionId, true, computerId);
  const { retryTimeline } = useChatSessionTimelineLifecycle({
    sessionId, observerComputerId: computerId, sessionAvailable: true, streamState,
    sessionHistoryQuery: history, activeTurnQuery: active,
  });
  const blocks = useSessionBlocks({ sessionId, streamState, sessionHistory: history.data });
  return { blocks, history, active, retryTimeline, disconnected: streamState?.showReconnectControls };
}
