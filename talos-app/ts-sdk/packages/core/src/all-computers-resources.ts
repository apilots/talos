import {
  aggregateAllComputersPage,
  compareAllComputersSortKey,
  type AggregateAllComputersPageResult,
  type AllComputersSortKey,
  type ComputerDescriptor,
} from "./all-computers";
import * as AppProtocol from "./generated/app-protocol";
import { TalosApiError } from "./adapters";

export type ListComputersFn = (
  request: AppProtocol.ComputerListRequest,
  signal?: AbortSignal,
) => Promise<AppProtocol.ComputerListResponse>;

/** Normalize seconds or milliseconds epoch timestamps to milliseconds. */
export function toAllComputersEpochMs(value: number): number {
  return value > 0 && value < 1e12 ? value * 1000 : value;
}

/** Collect the full Computer directory when callers do not supply a pre-fetched slice. */
export async function resolveAllComputersList(
  listComputers: ListComputersFn,
  computers?: readonly ComputerDescriptor[],
  signal?: AbortSignal,
): Promise<readonly ComputerDescriptor[]> {
  return computers ?? readDirectory(listComputers, signal);
}

// GET /v1/computers/local is the host identity endpoint, even when the
// authorized Computer itself has the literal ID "local". Only the directory
// supplies its availability and ownership. Never infer either from identity.
export async function readLocalComputer(listComputers: ListComputersFn, signal?: AbortSignal): Promise<AppProtocol.NodeInfo> {
  const nodes = await readDirectory(listComputers, signal, "local");
  const local = nodes.find(node => node.nodeId === "local");
  if (local) return local;
  throw new TalosApiError({ code: AppProtocol.ErrorCode.ResourceNotFound, message: "Computer not found.", localization: null });
}

async function readDirectory(listComputers: ListComputersFn, signal?: AbortSignal, stopAt?: string) {
  const all: AppProtocol.NodeInfo[] = [];
  const seenCursors = new Set<string>();
  let cursor: string | null = null;
  do {
    const page = await listComputers({ limit: 200, ...(cursor ? { cursor } : {}) }, signal);
    all.push(...page.data);
    if ((stopAt && page.data.some(node => node.nodeId === stopAt)) || !page.nextCursor || seenCursors.has(page.nextCursor)) {
      break;
    }
    seenCursors.add(page.nextCursor);
    cursor = page.nextCursor;
  } while (cursor);
  return all;
}

/** Options for {@link listAllComputersProjects}. */
export interface ListAllComputersProjectsOptions {
  limit?: number;
  cursor?: string;
  computers?: readonly ComputerDescriptor[];
  signal?: AbortSignal;
}

/** Deterministic All Computers sort key for a Project record. */
export function projectAllComputersSortKey(
  project: Pick<AppProtocol.ProjectInfo, "nodeId" | "project_id" | "updated_at" | "created_at">,
  computer?: Pick<ComputerDescriptor, "nodeId">,
): AllComputersSortKey {
  const timestamp = toAllComputersEpochMs(project.updated_at || project.created_at || 0);
  return {
    timestamp,
    computerId: computer?.nodeId ?? project.nodeId,
    resourceId: project.project_id,
  };
}

/** Concurrently aggregate Projects across all online Computers via {@link aggregateAllComputersPage}. */
export async function listAllComputersProjects(
  deps: {
    listComputers: ListComputersFn;
    listComputerProjects: (
      computerId: string,
      request: AppProtocol.ProjectListRequest,
      signal?: AbortSignal,
    ) => Promise<AppProtocol.ProjectListResponse>;
  },
  options: ListAllComputersProjectsOptions = {},
): Promise<AggregateAllComputersPageResult<AppProtocol.ProjectInfo>> {
  const computers = await resolveAllComputersList(deps.listComputers, options.computers, options.signal);
  const perComputerProjects = new Map<string, Promise<AppProtocol.ProjectInfo[]>>();
  const fetchComputerProjects = (computer: ComputerDescriptor) => {
    let pending = perComputerProjects.get(computer.nodeId);
    if (!pending) {
      pending = deps.listComputerProjects(computer.nodeId, { nodeId: computer.nodeId }, options.signal)
        .then((response) => response.projects);
      perComputerProjects.set(computer.nodeId, pending);
    }
    return pending;
  };

  if (options.limit !== undefined) {
    return aggregateAllComputersPage({
      computers,
      limit: options.limit,
      cursor: options.cursor,
      fetchComputerPage: fetchComputerProjects,
      sortKeyOf: projectAllComputersSortKey,
    });
  }

  return collectAllPages(computers, fetchComputerProjects, projectAllComputersSortKey, options.cursor);
}

/** Options for {@link listAllComputersSessions}. */
export interface ListAllComputersSessionsOptions {
  pinned?: boolean;
  withoutProject?: boolean;
  providerKind?: AppProtocol.AgentProviderKind | null;
  boundAgentId?: string | null;
  projectId?: string | null;
  limit?: number | null;
  offset?: number | null;
  cursor?: string;
  computers?: readonly ComputerDescriptor[];
  signal?: AbortSignal;
}

/** Deterministic All Computers sort key for a Session summary. */
export function sessionAllComputersSortKey(
  session: Pick<AppProtocol.SessionListEntry, "nodeId" | "id" | "lastActivity" | "createdAt">,
  computer?: Pick<ComputerDescriptor, "nodeId">,
): AllComputersSortKey {
  const timestamp = toAllComputersEpochMs(session.lastActivity || session.createdAt || 0);
  return {
    timestamp,
    computerId: computer?.nodeId ?? session.nodeId,
    resourceId: session.id,
  };
}

/** Concurrently aggregate Sessions across all online Computers via {@link aggregateAllComputersPage}. */
export async function listAllComputersSessions(
  deps: {
    listComputers: ListComputersFn;
    listComputerSessions: (
      computerId: string,
      request: AppProtocol.SessionListRequest,
      signal?: AbortSignal,
    ) => Promise<AppProtocol.SessionListResponse>;
  },
  options: ListAllComputersSessionsOptions = {},
): Promise<AggregateAllComputersPageResult<AppProtocol.SessionListEntry>> {
  const computers = await resolveAllComputersList(deps.listComputers, options.computers, options.signal);
  const offset = options.offset && options.offset > 0 ? Math.floor(options.offset) : 0;

  if (options.limit != null) {
    const requestedLimit = Math.max(1, Math.floor(options.limit));
    const result = await aggregateAllComputersPage({
      computers,
      limit: offset + requestedLimit,
      cursor: options.cursor,
      fetchComputerPage: async (computer, pageOptions) => {
        const collected: AppProtocol.SessionListEntry[] = [];
        let after: string | undefined;
        for (;;) {
          const response = await deps.listComputerSessions(computer.nodeId, {
            nodeId: computer.nodeId,
            providerKind: options.providerKind ?? null,
            boundAgentId: options.boundAgentId ?? null,
            pinned: options.pinned, withoutProject: options.withoutProject, projectId: options.projectId ?? null,
            limit: pageOptions.limit,
            offset: null,
            after,
          }, options.signal);
          for (const item of response.sessions) {
            if (!pageOptions.after || compareAllComputersSortKey(sessionAllComputersSortKey(item, computer), pageOptions.after) > 0) {
              collected.push(item);
            }
          }
          after = response.nextCursor;
          if (!after || collected.length >= pageOptions.limit) {
            break;
          }
        }
        return collected;
      },
      sortKeyOf: sessionAllComputersSortKey,
    });
    return offset > 0
      ? { ...result, items: result.items.slice(offset, offset + requestedLimit) }
      : result;
  }

  const perComputerSessions = new Map<string, Promise<AppProtocol.SessionListEntry[]>>();
  const fetchAllComputerSessions = (computer: ComputerDescriptor) => {
    let pending = perComputerSessions.get(computer.nodeId);
    if (!pending) {
      pending = deps.listComputerSessions(computer.nodeId, {
        nodeId: computer.nodeId,
        providerKind: options.providerKind ?? null,
        boundAgentId: options.boundAgentId ?? null,
        pinned: options.pinned, withoutProject: options.withoutProject, projectId: options.projectId ?? null,
        limit: null,
        offset: null,
      }, options.signal).then((response) => response.sessions);
      perComputerSessions.set(computer.nodeId, pending);
    }
    return pending;
  };

  const collected = await collectAllPages(computers, fetchAllComputerSessions, sessionAllComputersSortKey, options.cursor);
  return offset > 0 ? { ...collected, items: collected.items.slice(offset) } : collected;
}

async function collectAllPages<T>(
  computers: readonly ComputerDescriptor[],
  fetchComputerPage: (computer: ComputerDescriptor) => Promise<readonly T[]>,
  sortKeyOf: (item: T, computer: ComputerDescriptor) => AllComputersSortKey,
  initialCursor?: string,
): Promise<AggregateAllComputersPageResult<T>> {
  const items: AggregateAllComputersPageResult<T>["items"] = [];
  let cursor = initialCursor;
  let unavailableComputers: AggregateAllComputersPageResult<T>["unavailableComputers"] = [];
  do {
    const page = await aggregateAllComputersPage({
      computers,
      limit: 10_000,
      cursor,
      fetchComputerPage,
      sortKeyOf,
    });
    items.push(...page.items);
    unavailableComputers = page.unavailableComputers;
    cursor = page.nextCursor;
  } while (cursor !== undefined);
  return { items, unavailableComputers };
}
