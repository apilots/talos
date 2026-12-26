import { skipToken, useQueries, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { useProductScope, useSelectedComputerId } from "@/features/computers";
import { listSessions } from "../api";
import { chatKeys } from "./chat-query-keys";

const WINDOW_REFRESH_MS = 30_000;

type Group = { pinned: boolean; projectId: string | null };
type SessionWindow = AppProtocol.SessionListResponse & { headCursor?: string; depth: number; refreshedAt: number };

async function readWindow(
  nodeId: string, group: Group, previous?: SessionWindow, append = false, invalidated = false,
): Promise<SessionWindow> {
  const read = (after?: string) => listSessions(nodeId, {
    ...group,
    withoutProject: !group.pinned && !group.projectId,
    limit: group.pinned ? null : group.projectId ? (after ? 10 : 5) : 20,
    offset: null,
    after,
  });
  if (append && previous?.nextCursor) {
    const page = await read(previous.nextCursor);
    return { ...previous, nextCursor: page.nextCursor, depth: previous.depth + 1,
      sessions: [...previous.sessions, ...page.sessions] };
  }
  const head = await read();
  const headCursor = head.nextCursor;
  // Changes on another client can leave the head unchanged. Periodically refresh
  // already loaded pages without advancing past the user's scroll position.
  if (previous && headCursor && previous.headCursor === headCursor && !invalidated
    && Date.now() - previous.refreshedAt < WINDOW_REFRESH_MS) {
    return { ...previous, sessions: [...head.sessions, ...previous.sessions.slice(head.sessions.length)] };
  }
  let depth = 1;
  let nextCursor = headCursor;
  const sessions = [...head.sessions];
  while (nextCursor && depth < (previous?.depth ?? 1)) {
    const page = await read(nextCursor);
    sessions.push(...page.sessions);
    nextCursor = page.nextCursor;
    depth++;
  }
  return { sessions, nextCursor, headCursor, depth, refreshedAt: Date.now() };
}

export function useSidebarSessions(available: boolean, openProjects: string[]) {
  const nodeId = useSelectedComputerId();
  const scope = useProductScope();
  const client = useQueryClient();
  const groups: Group[] = [
    { pinned: true, projectId: null }, { pinned: false, projectId: null },
    ...openProjects.map(projectId => ({ pinned: false, projectId })),
  ];
  const queries = groups.map(group => {
    const queryKey = [...chatKeys.sessions(scope), nodeId, group];
    return {
      queryKey,
      queryFn: available && nodeId ? () => {
        const state = client.getQueryState<SessionWindow>(queryKey);
        return readWindow(nodeId, group, state?.data, false, state?.isInvalidated);
      } : skipToken,
      refetchInterval: 5_000,
    } as const;
  });
  const results = useQueries({ queries });
  const rows = new Map<string, AppProtocol.SessionListEntry>();
  const next = new Map<string | null, () => void>();
  const retry = new Map<string | null, () => void>();
  results.forEach((result, index) => {
    const group = groups[index];
    const queryKey = [...chatKeys.sessions(scope), nodeId, group];
    for (const entry of result.data?.sessions ?? []) {
      if (!rows.has(entry.id)) rows.set(entry.id, entry);
    }
    if (result.data?.nextCursor && nodeId && available) {
      const load = () => {
        const state = client.getQueryState<SessionWindow>(queryKey);
        if (state?.fetchStatus !== "idle" || state.data !== result.data) return;
        // Use the same cache key so cancellation, pinning and deletion cover pending pages.
        void client.prefetchQuery({
          queryKey, staleTime: 0,
          queryFn: () => readWindow(nodeId, group, state.data, true),
        });
      };
      (result.isError ? retry : next).set(group.projectId, load);
    } else if (result.isError && group.projectId) {
      retry.set(group.projectId, () => { void result.refetch(); });
    }
  });
  return {
    data: [...rows.values()], next, retry,
    error: results.find((result, index) => !groups[index].projectId && !result.data && result.error)?.error,
    isFetching: results.some(result => result.isFetching),
    refetch: () => Promise.all(results.map(result => result.refetch())),
  };
}
