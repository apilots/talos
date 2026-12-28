import type { PendingUserAction, UserActionResponse } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { getTalosClient } from "@/shared/api/client";
import { sessionCheckoutKey } from "@/shared/api/computer-queries";

export function useSessionWorktree(scope: string, sessionId: string, enabled: boolean) {
  const queries = useQueryClient();
  // Share checkout invalidations after tools run, without resolving the checkout to check its status.
  const queryKey = [...sessionCheckoutKey(scope, sessionId), "worktree"] as const;
  const { data } = useQuery({
    queryKey,
    enabled,
    queryFn: async () => (await getTalosClient({ sessionId, readOnly: true })).fs.gitWorktree({ action: "status", sessionId }),
    retry: false,
    refetchOnMount: "always",
    refetchOnWindowFocus: "always",
    refetchInterval: ({ state }) => state.data?.unavailable || state.data?.removal?.state === "approved" ? 5000 : 30000,
  });
  const { t } = useTranslation("chat");
  const decision = useMutation({
    mutationFn: async ({ operationId, response }: { operationId: string; response: UserActionResponse }) => {
      const client = await getTalosClient({ sessionId });
      return client.fs.gitWorktree({ action: "respondRemoval", sessionId, operationId, response });
    },
    onSuccess: async (result) => {
      await queries.cancelQueries({ queryKey });
      queries.setQueryData(queryKey, result);
    },
    onError: () => queries.invalidateQueries({ queryKey }),
  });
  const removal = enabled && data?.removal?.state === "pendingApproval" ? data.removal : undefined;
  const action: PendingUserAction | undefined = removal && {
    actionId: removal.operationId, callId: removal.operationId, state: "pending",
    params: {
      type: "externalPermission",
      params: {
        title: t("worktree.removeTitle"),
        description: t("worktree.removeDescription", {
          path: removal.checkout, branch: removal.branch, head: removal.head, ref: removal.mergedInto, commit: removal.mergeCommit,
        }),
        subject: null,
        options: [{ id: "remove", label: t("worktree.removeOnce"), kind: "allowOnce" }],
      },
    },
  };
  const confirmation = action && {
    action, disabled: decision.isPending,
    error: decision.error && decision.variables?.operationId === action.actionId
      ? userVisibleErrorMessage(decision.error, t("worktree.removeFailed")) : undefined,
    onSubmit: (response: UserActionResponse) => decision.mutate({ operationId: action.actionId, response }),
  };
  const recoveryPath = data?.checkout ?? data?.nativeRecovery?.path;
  const recovery = enabled && data?.unavailable && recoveryPath ? {
    path: recoveryPath,
    async list() {
      const client = await getTalosClient({ sessionId, readOnly: true });
      const { worktrees } = await client.fs.gitWorktree({ action: "list", sessionId });
      return worktrees.filter((entry) => (!entry.sessionId && entry.checkout !== data.checkout)
        || (data.nativeRecovery && entry.sessionId === sessionId && entry.checkout === data.checkout)).map((entry) => entry.checkout);
    },
    async repair(checkout: string | null) {
      const client = await getTalosClient({ sessionId });
      let result;
      try {
        result = await client.fs.gitWorktree(checkout === null
          ? { action: "unbind", sessionId }
          : { action: "rebind", sessionId, checkout });
      } catch (error) {
        const expected = data.nativeRecovery;
        if (!expected || !window.confirm(t("worktree.freshContext"))) throw error;
        result = await client.fs.gitWorktree({ action: "recoverWithFreshContext", sessionId, checkout, expected });
      }
      await queries.cancelQueries({ queryKey });
      queries.setQueryData(queryKey, result);
      await queries.invalidateQueries({ queryKey: sessionCheckoutKey(scope, sessionId), exact: true });
    },
  } : undefined;
  const failed = data?.removal?.state === "failed" && decision.variables?.operationId === data.removal.operationId;
  return { recovery, confirmation, error: failed ? userVisibleErrorMessage(decision.error, t("worktree.removeFailed")) : undefined };
}
