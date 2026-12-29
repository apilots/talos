import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { chatKeys, recheckHandoff, useConnectionKey } from "@/features/chat";

function cleanupUnconfirmed(error: unknown) {
  return error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.RunCleanupUnconfirmed;
}

export function useDelegations(nodeId: string, sessionId: string, handoffs: string[]) {
  const { t } = useTranslation("agents");
  const scope = useConnectionKey();
  const cache = useQueryClient();
  const queryKey = chatKeys.delegations(scope, sessionId, nodeId);
  const activity = async (action: AppProtocol.SessionActivityAction) => {
    const client = await getTalosClient({ nodeId, sessionId });
    const result = await client.sessions.activity({ sessionId, action });
    if (result.type !== "delegations") throw new Error(t("delegationsFailed"));
    return result;
  };
  const historyKey = chatKeys.sessionHistory(scope, sessionId);
  const stop = useMutation({
    mutationKey: queryKey,
    mutationFn: ({ id }: Pick<AppProtocol.AgentDelegation, "id" | "requestId">) => activity({ type: "cancelDelegation", id }),
    onSettled: async (snapshot, error, { requestId }) => {
      // The stop is durable before the member confirms cleanup.
      if (!snapshot && !cleanupUnconfirmed(error)) return;
      await cache.cancelQueries({ queryKey });
      if (snapshot) cache.setQueryData(queryKey, snapshot);
      if (!snapshot?.items.some(item => item.requestId === requestId)) {
        await cache.cancelQueries({ queryKey: historyKey });
        cache.setQueryData<AppProtocol.SessionHistoryResponse>(historyKey, current => recheckHandoff(current, requestId));
      }
      await Promise.all([
        cache.invalidateQueries({ queryKey: historyKey }),
        !snapshot && cache.invalidateQueries({ queryKey }),
      ]);
    },
  });
  const stopError = stop.isError ? (cleanupUnconfirmed(stop.error) ? t("errors:cleanupUnconfirmed") : t("stopFailed")) : null;
  const branches = useQuery({
    queryKey, enabled: Boolean(sessionId), retry: false,
    queryFn: () => activity({ type: "delegations" }),
    refetchInterval: query => !stop.isPending && !query.state.error && query.state.data?.items.length ? 2_000 : false,
  });
  // A handoff changes the contents of this session's live list, not its identity.
  // Reusing an earlier (often empty) list can discard a just-completed branch.
  const revision = JSON.stringify(handoffs);
  const previous = useRef(revision);
  useEffect(() => {
    if (previous.current === revision) return;
    previous.current = revision;
    if (!sessionId) return;
    // A refetch alone can join an in-flight, pre-handoff initial read.
    const key = chatKeys.delegations(scope, sessionId, nodeId);
    void cache.cancelQueries({ queryKey: key }).then(() => cache.invalidateQueries({ queryKey: key }));
  }, [cache, nodeId, revision, scope, sessionId]);
  return { branches, stop, stopError };
}
