import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { retrySessionRead } from "../session-read";
import type { SessionHistoryResponse } from "@talos/sdk-browser";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { getSessionHistory } from "../api";
import { chronological, mergeHistoryPages, refreshSessionHistory, hasHistoryTurn } from "../session-history-pages";
import { chatKeys, useConnectionKey } from "./chat-query-keys";
import {
  getSessionGeneration,
  sessionGenerationScopeKey,
  useSessionGeneration,
} from "./rowIdentityLedger";

export function useSessionHistoryQuery(sessionId: string, enabled = true, computerId = sessionRouteComputer(sessionId)) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  const queryKey = chatKeys.sessionHistory(connectionKey, sessionId, computerId);
  const scopeKey = sessionGenerationScopeKey(connectionKey, sessionId, computerId);
  const currentGeneration = useSessionGeneration(scopeKey);
  const query = useQuery({
    queryKey,
    queryFn: ({ queryKey: requestedKey }) =>
      refreshSessionHistory(sessionId, computerId, () => queryClient.getQueryData<SessionHistoryResponse>(requestedKey), connectionKey),
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    enabled: Boolean(sessionId) && enabled,
    retry: retrySessionRead,
  });
  const older = useMutation({
    mutationFn: (request: { sessionId: string; computerId: string | undefined; cursor: string; history: SessionHistoryResponse; queryKey: typeof queryKey; scopeKey: string; generation: number }) =>
      getSessionHistory(request.sessionId, request.computerId, request.cursor),
    onSuccess: (page, request) => {
      if (request.generation !== getSessionGeneration(request.scopeKey)) {
        return;
      }
      queryClient.setQueryData<SessionHistoryResponse>(request.queryKey, current =>
        current && current.nextCursor === request.cursor &&
          current.historyGeneration === request.history.historyGeneration &&
          (page.historyGeneration === undefined || current.historyGeneration === undefined || page.historyGeneration === current.historyGeneration)
          ? { ...mergeHistoryPages(current, chronological(page)), nextCursor: page.nextCursor } : current);
    },
  });
  const olderBoundary = older.variables?.history.data[0]?.completedEventSeq;
  const ownsOlderRequest = older.variables?.sessionId === sessionId && older.variables.computerId === computerId &&
    older.variables.queryKey[1] === connectionKey &&
    older.variables.generation === currentGeneration &&
    older.variables.history.historyGeneration === query.data?.historyGeneration &&
    olderBoundary !== undefined && Boolean(query.data && hasHistoryTurn(query.data, olderBoundary));
  return {
    ...query,
    // Background failures retain the readable tail and must not stop live observation.
    isSuccess: Boolean(query.data),
    isFetchedAfterMount: Boolean(query.data),
    isFetching: query.isFetching || (ownsOlderRequest && older.isPending),
    isFetchingNextPage: ownsOlderRequest && older.isPending,
    hasNextPage: Boolean(query.data?.nextCursor),
    olderPageError: ownsOlderRequest ? older.error : null,
    fetchNextPage: () => {
      if (!query.data?.nextCursor || query.isFetching || (ownsOlderRequest && older.isPending)) return;
      older.mutate({ sessionId, computerId, cursor: query.data.nextCursor, history: query.data, queryKey, scopeKey, generation: getSessionGeneration(scopeKey) });
    },
  };
}
