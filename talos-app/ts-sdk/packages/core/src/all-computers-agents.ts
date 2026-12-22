import {
  aggregateAllComputersPage,
  compareAllComputersSortKey,
  type AggregateAllComputersPageResult,
  type AllComputersSortKey,
  type ComputerDescriptor,
} from "./all-computers";
import type * as AppProtocol from "./generated/app-protocol";

/** Options for {@link listAllComputersAgents}. */
export interface ListAllComputersAgentsOptions {
  query?: string | null;
  cursor?: string;
  limit?: number;
  computers?: readonly ComputerDescriptor[];
  signal?: AbortSignal;
}

function toEpochMs(value: number): number {
  return value > 0 && value < 1e12 ? value * 1000 : value;
}

/** Deterministic All Computers sort key for an Agent summary. */
export function agentAllComputersSortKey(
  agent: Pick<AppProtocol.AgentSummary, "activity" | "agentRef" | "metadata">,
  computer?: Pick<ComputerDescriptor, "nodeId">,
): AllComputersSortKey {
  const timestamp = agent.activity?.lastActivityAt !== undefined
    ? toEpochMs(agent.activity.lastActivityAt)
    : toEpochMs(agent.metadata?.updatedAt ?? agent.metadata?.createdAt ?? 0);
  return {
    timestamp,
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
  const collected: AppProtocol.AgentSummary[] = [];
  let pageCursor: string | null | undefined;
  do {
    const response = await listAgents({
      nodeId: computer.nodeId,
      query: query || undefined,
      cursor: pageCursor ?? undefined,
      limit: pageOptions.limit,
    }, signal);
    for (const item of response.data) {
      if (!pageOptions.after || compareAllComputersSortKey(agentAllComputersSortKey(item, computer), pageOptions.after) > 0) {
        collected.push(item);
      }
    }
    pageCursor = response.nextCursor;
  } while (pageCursor && collected.length < pageOptions.limit);
  return collected;
}

/** Concurrently aggregate Agent summaries across all online Computers using a global cursor. */
export async function listAllComputersAgents(
  deps: {
    listComputers: (
      request: AppProtocol.ComputerListRequest,
      signal?: AbortSignal,
    ) => Promise<AppProtocol.ComputerListResponse>;
    listComputerAgents: (
      computerId: string,
      request: AppProtocol.AgentListRequest,
      signal?: AbortSignal,
    ) => Promise<AppProtocol.AgentListResponse>;
  },
  options: ListAllComputersAgentsOptions = {},
): Promise<AggregateAllComputersPageResult<AppProtocol.AgentSummary>> {
  const computers = options.computers ?? await (async () => {
    const all: ComputerDescriptor[] = [];
    let cursor: string | null = null;
    do {
      const page = await deps.listComputers({ limit: 200, ...(cursor ? { cursor } : {}) }, options.signal);
      all.push(...page.data);
      cursor = page.nextCursor;
    } while (cursor);
    return all;
  })();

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
