import type { SessionInfo } from "@talos/sdk-browser";
import { QueryClient } from "@tanstack/react-query";
import { sessionRouteComputer } from "./session-route";

/** Transport ownership reads share the same actor-scoped cache as product observers. */
export const productQueries = new QueryClient({
  defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: false } },
});

export const sessionDetailKey = (scope: string, id: string, computerId = sessionRouteComputer(id)) =>
  computerId ? ["talos", scope, "session", id, computerId] as const : ["talos", scope, "session", id] as const;

export const sessionCheckoutKey = (scope: string, sessionId?: string) =>
  ["talos", scope, "git-checkout", "session", sessionId] as const;

/** Reuse display metadata only when the existing cache identifies one product. */
function cachedSessionComputer(queries: QueryClient, scope: string, sessionId: string): string | undefined {
  const computers = new Set(queries.getQueriesData<SessionDetail>({
    queryKey: ["talos", scope, "session", sessionId],
  }).flatMap(([, detail]) => detail?.session.nodeId ? [detail.session.nodeId] : []));
  return computers.size === 1 ? [...computers][0] : undefined;
}

/** Freeze the addressed Computer before any transport or identity lookup. */
export function productComputer(
  queries: QueryClient,
  scope: string,
  { sessionId, nodeId }: { sessionId?: string | null; nodeId?: string | null },
  selected?: string,
): string | undefined {
  if (!sessionId) return nodeId ?? selected;
  return sessionRouteComputer(sessionId) ?? nodeId ?? cachedSessionComputer(queries, scope, sessionId) ?? selected;
}

export function sessionComputer(queries: QueryClient, scope: string, sessionId: string): string | undefined {
  return productComputer(queries, scope, { sessionId });
}

/** Display metadata remains in the original actor and product-scoped query cache. */
export interface SessionDetail {
  session: SessionInfo;
  owner?: "desktop" | "server";
}
