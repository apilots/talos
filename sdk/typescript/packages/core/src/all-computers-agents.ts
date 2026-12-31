import {
  aggregateAllComputersPage,
  compareAllComputersSortKey,
  type AggregateAllComputersPageResult,
  type AllComputersSortKey,
  type ComputerDescriptor,
} from "./all-computers";
import {
  resolveAllComputersList,
  toAllComputersEpochMs,
  type ListComputersFn,
} from "./all-computers-resources";
import type * as AppProtocol from "./generated/app-protocol";

/** Options for {@link listAllComputersAgents}. */
export interface ListAllComputersAgentsOptions {
  query?: string | null;
  cursor?: string;
  limit?: number;
  computers?: readonly ComputerDescriptor[];
  signal?: AbortSignal;
}

/** Maximum per-request limit accepted by the server's `agent/list` endpoint. */
export const MAX_AGENT_LIST_LIMIT = 100;

/** Deterministic All Computers sort key for an Agent summary. */
export function agentAllComputersSortKey(
  agent: Pick<AppProtocol.AgentSummary, "activity" | "agentRef" | "metadata">,
  computer?: Pick<ComputerDescriptor, "nodeId">,
): AllComputersSortKey {
  const rawTimestamp = agent.activity?.lastActivityAt
    ?? (agent.metadata?.updatedAt || agent.metadata?.createdAt || 0);
  return {
    timestamp: toAllComputersEpochMs(rawTimestamp),
    computerId: computer?.nodeId ?? agent.agentRef.nodeId,
    resourceId: agent.agentRef.agentId,
  };
}

/** Collect a Computer's Agent summaries strictly after `after` using cursor pagination. */
export async function fetchComputerAgentPage(
  listAgents: (
    request: AppProtocol.AgentListRequest,
    signal?: AbortSignal,
  ) => Promise<AppProtocol.AgentListResponse>,
  computer: ComputerDescriptor,
  pageOptions: { limit: number; after?: AllComputersSortKey },
  query?: string | null,
  signal?: AbortSignal,
): Promise<AppProtocol.AgentSummary[]> {
  const targetLimit = Number.isFinite(pageOptions.limit)
    ? Math.max(1, Math.floor(pageOptions.limit))
    : 1;
  const collected: AppProtocol.AgentSummary[] = [];
  const seenCursors = new Set<string>();
  let pageCursor: string | null | undefined;
  do {
    const remaining = targetLimit - collected.length;
    const rpcLimit = remaining > 0
      ? Math.min(remaining, MAX_AGENT_LIST_LIMIT)
      : MAX_AGENT_LIST_LIMIT;
    const response = await listAgents({
      nodeId: computer.nodeId,
      query: query || undefined,
      cursor: pageCursor ?? undefined,
      limit: rpcLimit,
    }, signal);
    for (const item of response.data) {
      if (!pageOptions.after || compareAllComputersSortKey(agentAllComputersSortKey(item, computer), pageOptions.after) > 0) {
        collected.push(item);
      }
    }
    const nextCursor = response.nextCursor ?? null;
    if (!nextCursor || seenCursors.has(nextCursor)) {
      break;
    }
    seenCursors.add(nextCursor);
    pageCursor = nextCursor;
  } while (pageCursor);
  return collected;
}

/** Concurrently aggregate Agent summaries across all online Computers using a global cursor. */
export async function listAllComputersAgents(
  deps: {
    listComputers: ListComputersFn;
    listComputerAgents: (
      computerId: string,
      request: AppProtocol.AgentListRequest,
      signal?: AbortSignal,
    ) => Promise<AppProtocol.AgentListResponse>;
  },
  options: ListAllComputersAgentsOptions = {},
): Promise<AggregateAllComputersPageResult<AppProtocol.AgentSummary>> {
  const computers = await resolveAllComputersList(deps.listComputers, options.computers, options.signal);

  return aggregateAllComputersPage({
    computers,
    limit: options.limit ?? 50,
    cursor: options.cursor,
    fetchComputerPage: (computer, pageOptions) => fetchComputerAgentPage(
      (request, signal) => deps.listComputerAgents(computer.nodeId, request, signal),
      computer,
      pageOptions,
      options.query,
      options.signal,
    ),
    sortKeyOf: agentAllComputersSortKey,
  });
}
