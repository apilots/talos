import type { AppProtocol } from "@talos/sdk-core";
import { useInfiniteQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useConnectionKey } from "@/features/chat";
import { listSessions } from "@/features/chat/api";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { hasRealSessionTitle } from "@/shared/types/domain";
import { Button } from "@/shared/ui/Button";

export function AgentWorkSessions({ nodeId, agentId, active }: {
  nodeId: string;
  agentId: string;
  active: boolean;
}) {
  const { t, i18n } = useTranslation("agents");
  const scope = useConnectionKey();
  const sessions = useInfiniteQuery({
    queryKey: ["talos", scope, "workSessions", nodeId, agentId],
    enabled: active,
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam, signal }) => listSessions(nodeId, {
      nodeId,
      kind: "work",
      boundAgentId: agentId,
      projectId: null,
      offset: null,
      limit: 20,
      after: pageParam,
    }, signal),
    getNextPageParam: page => page.nextCursor ?? undefined,
    refetchInterval: query => active && !query.state.error ? 5_000 : false,
    retry: false,
  });
  if (sessions.isPending) return <p role="status" className="text-xs text-muted">{t("loading")}</p>;
  // Activity can reorder a session across page boundaries between reads.
  const items = new Map<string, AppProtocol.SessionListEntry>();
  for (const page of sessions.data?.pages ?? []) {
    for (const item of page.sessions) {
      if (!items.has(item.id)) items.set(item.id, item);
    }
  }
  if (!sessions.error && !items.size) {
    return <p role="status" className="py-4 text-center text-xs text-muted">{t("noWorkSessions")}</p>;
  }
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });
  return <>
    <ul className="divide-y divide-divider">
      {Array.from(items.values(), ({ id, title, lastActivity, hasActiveTurn }) => {
        const label = hasRealSessionTitle(title) ? title : t("workSessionLabel", { id: id.slice(-6) });
        return (
          <li className="py-3" key={id}>
            <p className="line-clamp-2 break-words text-[13px] leading-5 text-ink" title={label}>{label}</p>
            <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted">
              <time dateTime={new Date(lastActivity).toISOString()}>{date.format(lastActivity)}</time>
              <span className="inline-flex items-center gap-1.5">
                <span aria-hidden className={`size-1.5 rounded-full ${hasActiveTurn ? "bg-success" : "bg-muted/40"}`} />
                {t(hasActiveTurn ? "workStatus.running" : "idle")}
              </span>
            </div>
          </li>
        );
      })}
    </ul>
    {sessions.error ? <p role="alert" className="text-xs text-danger">{userVisibleErrorMessage(sessions.error, t("sessionsFailed"))}</p> : null}
    {sessions.hasNextPage ? (
      <Button variant="ghost" className="w-full text-xs" disabled={sessions.isFetching} onClick={() => void sessions.fetchNextPage()}>
        {t("loadMore")}
      </Button>
    ) : null}
  </>;
}
