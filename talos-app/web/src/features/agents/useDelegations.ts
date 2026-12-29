import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { chatKeys, useConnectionKey } from "@/features/chat";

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
  const refreshHistory = () => cache.invalidateQueries({ queryKey: chatKeys.sessionHistory(scope, sessionId) });
  const stop = useMutation({
    mutationFn: (id: string) => activity({ type: "cancelDelegation", id }),
    onSuccess: async snapshot => {
      await cache.cancelQueries({ queryKey });
      cache.setQueryData(queryKey, snapshot);
      await refreshHistory();
    },
  });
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
  return { branches, stop };
}
