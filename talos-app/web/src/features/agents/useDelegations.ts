import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { chatKeys, useConnectionKey } from "@/features/chat";

export function useDelegations(nodeId: string, sessionId: string, handoffs: string[]) {
  const { t } = useTranslation("agents");
  const scope = useConnectionKey();
  const cache = useQueryClient();
  const queryKey = ["talos", scope, "delegations", nodeId, sessionId, handoffs];
  const activity = async (action: AppProtocol.SessionActivityAction) => {
    const client = await getTalosClient({ nodeId, sessionId });
    const result = await client.sessions.activity({ sessionId, action });
    if (result.type !== "delegations") throw new Error(t("delegationsFailed"));
    return result.items;
  };
  const refreshHistory = () => cache.invalidateQueries({ queryKey: chatKeys.sessionHistory(scope, sessionId) });
  const stop = useMutation({
    mutationFn: (id: string) => activity({ type: "cancelDelegation", id }),
    onSuccess: async items => {
      await cache.cancelQueries({ queryKey });
      cache.setQueryData(queryKey, items);
      await refreshHistory();
    },
  });
  const branches = useQuery({
    queryKey, enabled: handoffs.length > 0, retry: false,
    queryFn: () => activity({ type: "delegations" }),
    refetchInterval: query => !stop.isPending && !query.state.error && query.state.data?.length ? 2_000 : false,
  });
  return { branches, stop, refreshHistory };
}
