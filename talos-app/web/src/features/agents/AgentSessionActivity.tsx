import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { outputContentToText } from "@/shared/types/domain";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import { ToolResultRenderer } from "@/widgets/message-list/ToolResultRenderer";
import { useModelsQuery } from "../chat/hooks/useChatQueries";
import { useProductScope } from "../computers/hooks";

function quotaWindowLabel(value: string | null, locale: string) {
  const period = value?.match(/^P(?:(\d+)D|T(\d+)H)$/);
  if (!period) return value;
  return new Intl.NumberFormat(locale, { style: "unit", unit: period[1] ? "day" : "hour", unitDisplay: "long" })
    .format(Number(period[1] ?? period[2]));
}

export function AgentSessionActivity({ sessionId, nodeId, agentId, lastCompletedEventSeq }: {
  sessionId: string; nodeId: string; agentId: string; lastCompletedEventSeq?: number;
}) {
  const { data: catalog } = useModelsQuery(nodeId, agentId);
  const capabilities = catalog?.agentCapabilities;
  const showWork = capabilities?.backgroundWork === true;
  const { t, i18n } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  // A short Turn can start and finish between consecutive active-Turn snapshots.
  const queryKey = ["talos", scope, "background-work", nodeId, agentId, sessionId, lastCompletedEventSeq];
  const activity = async (action: AppProtocol.SessionActivityAction) =>
    (await getTalosClient({ nodeId, sessionId })).sessions.activity({ sessionId, action });
  const stop = useMutation({
    mutationFn: async ({ kind, id }: Pick<AppProtocol.AgentWorkItem, "kind" | "id">) => {
      const result = await activity({ type: "cancelWork", kind, id });
      if (result.type !== "cancelWork" || result.item.kind !== kind || result.item.id !== id) throw new Error(t("stopFailed"));
      return result.item;
    },
    onSuccess: updated => {
      cache.setQueryData<AppProtocol.AgentWorkItem[]>(queryKey, items =>
        items?.map(item => item.kind === updated.kind && item.id === updated.id ? updated : item));
      // A native cancellation can be acknowledged before its final status is known.
      if (updated.status == null) return cache.invalidateQueries({ queryKey });
    },
  });
  const work = useQuery({
    queryKey, enabled: showWork,
    retry: (count, error) => count === 0 && isServiceUnavailable(error),
    refetchOnWindowFocus: false,
    refetchInterval: query => !stop.isPending && !query.state.error &&
      query.state.data?.some(item => item.status === "running" || item.status === "queued")
      ? 2_000 : false,
    queryFn: async () => {
      const result = await activity({ type: "backgroundWork" });
      if (result.type !== "backgroundWork") throw new Error(t("loadFailed"));
      return result.items;
    },
  });
  const account = useMutation({
    mutationFn: async () => {
      const result = await activity({ type: "accountStatus" });
      if (result.type !== "accountStatus") throw new Error(t("loadFailed"));
      return result.status;
    },
  });
  // Native replay is an explicit read and must not run on cache refresh or focus.
  const history = useMutation({
    mutationFn: async () => {
      const result = await activity({ type: "nativeHistory" });
      if (result.type !== "nativeHistory") throw new Error(t("loadFailed"));
      return result.messages;
    },
    onSuccess: () => { void cache.invalidateQueries({ queryKey }); },
  });

  if (!catalog) return null;
  return <>
    {showWork && <div className="space-y-2 text-xs">
      <div className="flex items-center justify-between text-[11px] text-muted">
        <span>{t("backgroundWork")}</span>
        <button type="button" aria-label={t("refreshWork")} disabled={work.isFetching || stop.isPending}
          className="rounded-lg p-1 hover:bg-hover disabled:opacity-40" onClick={() => void work.refetch()}>
          <RefreshCw aria-hidden size={13} />
        </button>
      </div>
      {work.isLoading && <p className="text-muted">{t("loading")}</p>}
      {work.error instanceof TalosApiError && work.error.code === AppProtocol.ErrorCode.ResourceExpired
        ? <p className="text-muted">{t("workDetached")}</p>
        : work.error ? <p role="alert" className="text-danger">{userVisibleErrorMessage(work.error, t("loadFailed"))}</p>
        : work.data?.length === 0 && <p className="text-muted">{t("noWork")}</p>}
      {work.data?.map(item => <div key={`${item.kind}:${item.id}`} className="space-y-2 rounded-xl border border-border p-3">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <p className="break-words">{item.title || item.id}</p>
            <p className="mt-1 text-[11px] text-muted">{t(`workKind.${item.kind}`)} · {t(`workStatus.${work.isError ? "unknown" : item.status ?? "unknown"}`)}</p>
          </div>
          {item.cancellable && <button type="button" className="rounded-lg border border-border px-2 py-1 text-[11px] hover:bg-hover disabled:opacity-40"
            disabled={stop.isPending || work.isFetching || work.isError} onClick={() => stop.mutate({ kind: item.kind, id: item.id })}>{t("stop")}</button>}
        </div>
        {item.output.length > 0 && <details>
          <summary className="cursor-pointer text-muted">{t("output")}</summary>
          {!work.isError && item.status ? <ToolResultRenderer compact contentItems={item.output} progress={[]} live={false}
            status={item.status === "completed" ? "done" : item.status === "failed" || item.status === "timed_out" ? "error" : item.status} />
            : <pre className="max-h-80 overflow-auto whitespace-pre-wrap break-words">{outputContentToText(item.output)}</pre>}
        </details>}
      </div>)}
      {stop.error && <p role="alert" className="text-danger">{userVisibleErrorMessage(stop.error, t("stopFailed"))}</p>}
    </div>}
    {capabilities?.accountStatus === true && <details className="border-t border-divider pt-4 text-xs" onToggle={event => {
      if (event.currentTarget.open && !account.isPending) account.mutate();
    }}>
      <summary className="cursor-pointer text-muted">{t("accountUsage")}</summary>
      <div className="mt-3 space-y-2">
        {account.isPending && <p className="text-muted">{t("loading")}</p>}
        {account.error && <p role="alert" className="text-muted">{userVisibleErrorMessage(account.error, t("loadFailed"))}</p>}
        {account.data?.authentication && <p>{t(`authState.${account.data.authentication}`)}</p>}
        {account.data?.quota?.length === 0 && <p className="text-muted">{t("noQuota")}</p>}
        {account.data?.quota?.map((pool, index) => <div key={index}>
          {pool.state && <p>{t(`quotaState.${pool.state}`)}</p>}
          {pool.meters.map((meter, position) => <p key={position} className="text-muted">
            {[quotaWindowLabel(meter.window, i18n.language), meter.usedPercent != null && t("percentUsed", { value: meter.usedPercent }),
              meter.remaining != null && t("remaining", { value: meter.remaining, unit: meter.unit ?? "" }),
              meter.used != null && meter.limit != null && `${meter.used} / ${meter.limit} ${meter.unit ?? ""}`,
              meter.resetsAt && t("resets", { time: new Date(meter.resetsAt).toLocaleString(i18n.language, { dateStyle: "medium", timeStyle: "short" }) }),
            ].filter(Boolean).join(" · ")}
          </p>)}
        </div>)}
      </div>
    </details>}
    {capabilities?.nativeHistory === true && <details className="border-t border-divider pt-4 text-xs" onToggle={event => {
      if (event.currentTarget.open && !history.isPending) history.mutate();
    }}>
      <summary className="cursor-pointer text-muted">{t("nativeHistory")}</summary>
      <div className="mt-3 max-h-80 space-y-3 overflow-y-auto">
        {history.isPending && <p className="text-muted">{t("loading")}</p>}
        {history.error && <p role="alert" className="text-danger">{userVisibleErrorMessage(history.error, t("loadFailed"))}</p>}
        {history.data?.length === 0 && <p className="text-muted">{t("noNativeHistory")}</p>}
        {history.data?.map(message => {
          const key = message.role + ":" + message.id;
          const content = <MarkdownRenderer text={message.text} className="markdown-body prose prose-sm max-w-none break-words text-xs" />;
          if (message.role === "reasoning") return <details key={key}>
            <summary className="cursor-pointer text-muted">{t("chat:timelineThinkingDetails")}</summary>
            {content}
          </details>;
          const role = message.role === "user" ? t("historyUser") : message.role === "assistant" ? t("historyAssistant") : t("historySession");
          return <div key={key}><p className="mb-1 font-medium text-muted">{role}</p>{content}</div>;
        })}
      </div>
    </details>}
  </>;
}
