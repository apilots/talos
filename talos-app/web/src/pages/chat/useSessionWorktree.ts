import { useQuery, useQueryClient } from "@tanstack/react-query";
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
    refetchInterval: ({ state }) => state.data?.checkout ? (state.data.unavailable ? 5000 : 30000) : false,
  });
  if (!enabled || !data?.unavailable || !data.checkout) return undefined;

  return {
    path: data.checkout,
    async list() {
      const client = await getTalosClient({ sessionId, readOnly: true });
      const { worktrees } = await client.fs.gitWorktree({ action: "list", sessionId });
      return worktrees.filter((entry) => !entry.sessionId && entry.checkout !== data.checkout).map((entry) => entry.checkout);
    },
    async repair(checkout: string | null) {
      const client = await getTalosClient({ sessionId });
      const result = await client.fs.gitWorktree(checkout === null
        ? { action: "unbind", sessionId }
        : { action: "rebind", sessionId, checkout });
      await queries.cancelQueries({ queryKey });
      queries.setQueryData(queryKey, result);
      await queries.invalidateQueries({ queryKey: sessionCheckoutKey(scope, sessionId), exact: true });
    },
  };
}
