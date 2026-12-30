import { ArrowLeft } from "lucide-react";
import { useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-browser";
import { isActiveSubagent, modelInfoForRef, useChildTranscript, useModelsQuery, useSessionQuery, useSubagents } from "@/features/chat";
import { ScrollToBottomButton } from "@/pages/chat/ScrollToBottomButton";
import { useChatSessionAutoScroll } from "@/pages/chat/useChatSessionAutoScroll";
import { useNowMs } from "@/shared/hooks/useNowMs";
import { formatDuration } from "@/shared/lib/formatDuration";
import { Button } from "@/shared/ui/Button";
import { MessageList } from "@/widgets/message-list/MessageList";
import { SubagentAvatar } from "./SubagentsMenu";

type Agent = AppProtocol.SessionSubagent;

function nameOf(agent: Agent) {
  const name = agent.subagent.path.replace(/^\/root\//, "").replaceAll("/", " / ").replaceAll("_", " ");
  return name.charAt(0).toUpperCase() + name.slice(1);
}

function AgentTime({ agent, now }: { agent: Agent; now: number }) {
  const { i18n } = useTranslation("chat");
  const active = isActiveSubagent(agent);
  const elapsed = Math.max(0, now - agent.statusAt * 1000);
  const minutes = Math.floor(elapsed / 60000);
  const [amount, unit] = minutes === 0 ? [0, "second"] as const : minutes < 60 ? [minutes, "minute"] as const : minutes < 1440
    ? [Math.floor(minutes / 60), "hour"] as const : [Math.floor(minutes / 1440), "day"] as const;
  return <time className="shrink-0 text-xs tabular-nums text-muted">
    {active ? formatDuration(elapsed) : new Intl.RelativeTimeFormat(i18n.resolvedLanguage, { numeric: "auto", style: "short" }).format(-amount, unit)}
  </time>;
}

export function ChildTranscript({ sessionId, streaming, transcript, followLatest }: {
  followLatest?: React.Ref<() => void>;
  sessionId: string; streaming: boolean; transcript: ReturnType<typeof useChildTranscript>;
}) {
  const { t } = useTranslation("chat");
  const { blocks, history, active, disconnected, retryTimeline } = transcript;
  const scroll = useChatSessionAutoScroll({ blocks, sessionId, isStreaming: streaming, isLoadingOlderHistory: history.isFetchingNextPage });
  useImperativeHandle(followLatest, () => scroll.followLatest, [scroll.followLatest]);
  return <>
    <div data-history-viewport="" className="min-h-0 flex-1 overflow-y-auto [overflow-anchor:none]" ref={scroll.viewportRef} onScroll={event => scroll.handleScroll(event.currentTarget)}>
      <div ref={scroll.contentRef} className="mx-auto w-full max-w-[920px] space-y-4 px-7 pb-6 pt-5">
        {history.hasNextPage && <Button variant="ghost" className="mx-auto flex text-xs" disabled={history.isFetching}
          onClick={() => { scroll.preserveHistoryPosition(); history.fetchNextPage(); }}>
          {t(history.olderPageError ? "olderHistoryFailed" : "loadOlderHistory")}
        </Button>}
        {history.error || active.error || disconnected ? <Button variant="ghost" onClick={() => {
          void history.refetch(); void active.refetch(); retryTimeline();
        }}>{t("subagents.error")} · {t("subagents.retry")}</Button> : null}
        {blocks.length ? <MessageList blocks={blocks} emptyTitle="" emptyDetail="" /> :
          !history.error && !active.error && <p className="text-sm text-muted">{t("subagents.loading")}</p>}
        <div ref={scroll.endRef} />
      </div>
    </div>
    {followLatest && scroll.readingHistory && <ScrollToBottomButton onClick={scroll.followLatest} />}
  </>;
}

function AgentDetail({ agent, computerId, back }: { agent: Agent; computerId: string; back: () => void }) {
  const { t } = useTranslation("chat");
  const transcript = useChildTranscript(agent.subagent.sessionId, computerId);
  const { data } = useModelsQuery(computerId);
  const { modelRef, reasoningEffort } = agent.modelSelection;
  const model = modelInfoForRef(data?.models, modelRef)?.name || modelRef.id;
  const effort = reasoningEffort === "xhigh" ? "Extra High" : reasoningEffort && reasoningEffort[0].toUpperCase() + reasoningEffort.slice(1);
  const label = effort ? `${model} · ${effort}` : model;
  const backRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => backRef.current?.focus({ preventScroll: true }), []);
  return <div className="flex h-full min-h-0 flex-col" onKeyDown={event => {
    if (event.key === "Escape" && !event.defaultPrevented) { event.preventDefault(); back(); }
  }}>
    <header className="flex h-10 shrink-0 items-center gap-2.5 border-b border-divider pl-2 pr-4">
      <Button ref={backRef} variant="ghost" className="-mr-1 size-8 shrink-0 p-0 text-muted" onClick={back} aria-label={t("subagents.back")}>
        <ArrowLeft size={17} strokeWidth={1.65} />
      </Button>
      <SubagentAvatar id={agent.subagent.sessionId} small />
      <h2 className="min-w-0 flex-1 truncate text-sm font-medium text-ink" title={nameOf(agent)}>{nameOf(agent)}</h2>
      <span className="flex max-w-[52%] items-baseline whitespace-nowrap text-[13px] text-muted/75" title={label}>
        <span className="truncate">{model}</span>
        {effort && <span className="shrink-0 whitespace-pre">{` · ${effort}`}</span>}
      </span>
    </header>
    <ChildTranscript sessionId={agent.subagent.sessionId} streaming={isActiveSubagent(agent)} transcript={transcript} />
  </div>;
}

export function SubagentsPanel({ sessionId, visible }: { sessionId: string; visible: boolean }) {
  const { data: root } = useSessionQuery(sessionId, false);
  return root ? <SubagentBrowser key={root.nodeId} sessionId={sessionId} computerId={root.nodeId} visible={visible} /> : null;
}

function SubagentBrowser({ sessionId, computerId, visible }: { sessionId: string; computerId: string; visible: boolean }) {
  const { t } = useTranslation("chat");
  const { agents, query } = useSubagents(sessionId, visible);
  const [selected, setSelected] = useState<Agent>();
  const list = useRef<HTMLDivElement>(null);
  const origin = useRef<string | undefined>(undefined);
  // Keep an open transcript mounted if a new child pushes this row off the loaded page.
  const detail = agents.find(agent => agent.subagent.sessionId === selected?.subagent.sessionId) ?? selected;
  const now = useNowMs(visible && !detail && agents.length > 0, agents.some(isActiveSubagent) ? 1000 : 60_000);
  useLayoutEffect(() => {
    if (!selected && origin.current) {
      const row = Array.from(list.current?.querySelectorAll<HTMLButtonElement>("[data-child]") ?? [])
        .find(button => button.dataset.child === origin.current);
      (row ?? list.current)?.focus({ preventScroll: true });
      origin.current = undefined;
    }
  }, [selected]);
  if (!visible) return null;
  if (query.isError && !detail) return <Button variant="ghost" className="m-4" onClick={() => void query.refetch()}>{t("subagents.error")} · {t("subagents.retry")}</Button>;
  const sections = [
    { title: t("subagents.active"), rows: agents.filter(isActiveSubagent) },
    { title: t("subagents.done"), rows: agents.filter(agent => agent.status === "completed") },
    { title: t("subagents.failed"), rows: agents.filter(agent => agent.status === "failed") },
    { title: t("subagents.interrupted"), rows: agents.filter(agent => agent.status === "interrupted") },
  ];
  return <>
    <div ref={list} tabIndex={-1} hidden={Boolean(detail)} className="h-full overflow-y-auto px-3 pb-6">
      {!agents.length && <p className="px-3 py-6 text-sm text-muted">{t(query.isPending ? "subagents.loading" : "subagents.empty")}</p>}
      {sections.map(({ title, rows }) => rows.length > 0 && <section key={title}>
        <h2 className="mb-2 mt-6 px-3 text-[13px] text-muted">{title}</h2>
        {rows.map(agent => <button key={agent.subagent.sessionId} type="button" data-child={agent.subagent.sessionId}
          className="flex w-full items-start gap-3 rounded-xl px-3 py-3 text-left hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand"
          onClick={() => { origin.current = agent.subagent.sessionId; setSelected(agent); }}>
          <SubagentAvatar id={agent.subagent.sessionId} />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm leading-6" title={agent.subagent.path}>{nameOf(agent)}</span>
            {isActiveSubagent(agent) && <span className="mt-0.5 block truncate text-[13px] text-muted">{t(`subagents.${agent.status}`)}</span>}
          </span>
          <AgentTime agent={agent} now={now} />
        </button>)}
      </section>)}
      {query.hasNextPage && <Button className="mx-auto flex" variant="ghost" disabled={query.isFetching} onClick={() => void query.fetchNextPage()}>{t("subagents.more")}</Button>}
    </div>
    {detail && <AgentDetail key={detail.subagent.sessionId} agent={detail} computerId={computerId} back={() => setSelected(undefined)} />}
  </>;
}
