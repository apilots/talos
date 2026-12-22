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

/** Deterministic All Computers sort key for an Agent summary. */
export function agentAllComputersSortKey(
  agent: Pick<AppProtocol.AgentSummary, "activity" | "agentRef" | "metadata">,
  computer?: Pick<ComputerDescriptor, "nodeId">,
): AllComputersSortKey {
  const timestamp = agent.activity?.lastActivityAt !== undefined
    ? toAllComputersEpochMs(agent.activity.lastActivityAt)
    : toAllComputersEpochMs(agent.metadata?.updatedAt ?? agent.metadata?.createdAt ?? 0);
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
