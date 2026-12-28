import { useInfiniteQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { useProductScope } from "@/features/computers";
import { getTalosClient } from "@/shared/api/client";
import type { AutomationTask } from "./model";

export function useAutomationList({ nodeId, sessionId, filter, enabled, onCreated }: {
  nodeId?: string;
  sessionId?: string;
  filter: AppProtocol.AutomationListScope;
  enabled: boolean;
  onCreated?: () => Promise<void>;
}) {
  const scope = useProductScope();
  const cache = useQueryClient();
  const key = ["talos", scope, "automation"];
  const tasks = useInfiniteQuery({
    queryKey: [...key, "list", nodeId, sessionId ?? null, filter],
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }) =>
      (await getTalosClient({ nodeId, sessionId })).automation.list({
        sessionId: sessionId ?? null,
        scope: filter,
        cursor: pageParam,
        limit: 30,
      }),
    getNextPageParam: (page) => page.nextCursor ?? undefined,
    enabled,
    refetchInterval: 5_000,
    retry: false,
  });
  const mutation = useMutation({
    mutationFn: async (request: AppProtocol.AutomationRequest) =>
      (await getTalosClient({ nodeId: sessionId ? nodeId : undefined, sessionId: request.sessionId }))
        .automation.execute(request),
    onSuccess: async (_, request) => {
      await cache.invalidateQueries({ queryKey: key });
      if (request.action.action.type === "create") await onCreated?.();
    },
  });
  const entries = tasks.data?.pages.flatMap(page => page.data.map((entry): AutomationTask =>
    entry.type === "goal" ? { type: "goal", value: entry.goal } : { type: "loop", value: entry.loopTask }
  )) ?? [];
  return { tasks, entries, mutation };
}
