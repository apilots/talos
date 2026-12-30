import { useCallback, useContext, useRef, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { ArrowLeft, MessageCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { AgentAvatar, defaultAgentAvatar, useAgentSummary } from "@/features/agents";
import { cn } from "@/shared/lib/cn";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import { getTalosClient } from "@/shared/api/client";
import { AgentConversationContext, AgentNames, type AgentContact } from "@/shared/i18n/systemNoticeMessage";
import { openResourceLink } from "@/shared/lib/open-resource";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

type Member = Pick<AppProtocol.AgentSummary, "agentRef" | "metadata" | "teamId" | "name">;

export function AgentExchangeView({ children, source, sessionId, activeRequests, members, origin, onSelect }: {
  children: ReactNode;
  source: Member;
  sessionId?: string;
  activeRequests: ReadonlyMap<string, unknown>;
  members: readonly Member[];
  origin: string;
  onSelect: (ref: AppProtocol.AgentRef) => void;
}) {
  const { t, i18n } = useTranslation("agents");
  const { agentRef } = source;
  const [contact, setContact] = useState<AgentContact>();
  const trigger = useRef<HTMLButtonElement>(null);
  function openExchange(next: AgentContact, button: HTMLButtonElement) {
    trigger.current = button;
    setContact(next);
  }
  function close() {
    setContact(undefined);
    requestAnimationFrame(() => trigger.current?.focus({ preventScroll: true }));
  }
  const listed = contact && members.find(m => m.agentRef.agentId === contact.peerId);
  // Deep links and paginated rosters may omit the other participant.
  const summary = useAgentSummary(contact && !listed ? { nodeId: agentRef.nodeId, agentId: contact.peerId } : undefined);
  const peer = listed ?? (summary.data?.teamId === source.teamId ? summary.data : undefined);
  const date = contact?.date;
  const locale = i18n.resolvedLanguage;
  return <AgentConversationContext.Provider value={{ agentId: agentRef.agentId, openExchange }}>
    <div className={contact ? "hidden" : "contents"}>{children}</div>
    {contact && sessionId && <section aria-label={t("exchange")} className="mx-auto flex min-h-0 w-full max-w-3xl flex-1 flex-col px-2 sm:px-5"
      onKeyDown={event => { if (event.key === "Escape") close(); }}>
      <header className="relative py-3 text-center">
        <button className="absolute left-1 top-3 rounded-full bg-surface p-2.5 text-ink hover:bg-hover" aria-label={t("backToChat")}
          type="button" autoFocus onClick={close}><ArrowLeft size={18} aria-hidden /></button>
        <h2 className="mx-12 text-base font-semibold">{t("exchange")}</h2>
        {origin && <div className="mx-12 truncate text-xs text-muted">{origin}</div>}
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-2 pb-6">
        {date && <time className="block py-5 text-center text-xs tabular-nums text-muted" dateTime={date.toISOString()}>
          {date.toDateString() === new Date().toDateString() ? t("today") : date.toLocaleDateString(locale)}{" "}
          {date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" })}
        </time>}
        <ExchangeMessages source={source} peer={peer}
          active={activeRequests.has(contact.requestId)} contact={contact} sessionId={sessionId} />
      </div>
      {peer && <button type="button" onClick={() => onSelect(peer.agentRef)}
        className="my-3 flex max-w-full items-center gap-2 self-center rounded-full border border-divider bg-surface px-5 py-2.5 text-sm font-medium hover:bg-hover">
        <MessageCircle size={17} aria-hidden className="shrink-0" /><span className="truncate">{t("directChat", { name: peer.name })}</span>
      </button>}
    </section>}
  </AgentConversationContext.Provider>;
}

function ExchangeMessages({ active, sessionId, contact, source, peer }: {
  active: boolean; sessionId: string; contact: AgentContact; source: Member; peer?: Member;
}) {
  const { t } = useTranslation("agents");
  const names = useContext(AgentNames);
  const { agentId, nodeId } = source.agentRef;
  const { requestId, peerId } = contact;
  const openLink = useCallback((url: string) => openResourceLink(url, nodeId, sessionId), [nodeId, sessionId]);
  const scope = useAppStore(state => connectionScope(state.connection));
  const messages = useQuery({
    queryKey: ["talos", scope, "exchange", nodeId, sessionId, requestId, active],
    queryFn: async () => {
      const client = await getTalosClient({ nodeId, sessionId });
      const result = await client.sessions.activity({ sessionId, action: { type: "exchange", requestId } });
      if (result.type !== "exchange") throw new Error(t("exchangeFailed"));
      return result.items;
    },
    retry: false,
    refetchInterval: query => active && !query.state.error ? 2_000 : false,
  });
  if (messages.isError) return <button type="button" className="p-4 text-xs text-danger" onClick={() => void messages.refetch()}>{t("exchangeFailed")}</button>;
  const thread = messages.data?.filter(({ sender, recipient }) =>
    (sender === agentId && recipient === peerId) || (sender === peerId && recipient === agentId));
  if (!thread?.length) return <p className="p-4 text-center text-xs text-muted" role="status">{t(messages.isPending ? "loading" : "exchangeEmpty")}</p>;
  return <ol>
    {thread.map(({ sender, text }, index) => {
      const fromPeer = sender === peerId;
      const startsGroup = thread[index - 1]?.sender !== sender;
      const member = fromPeer ? peer : source;
      const name = member?.name ?? names.get(sender) ?? t("member");
      return <li key={index} aria-label={name} className={cn("flex items-start gap-2.5",
        fromPeer ? "flex-row-reverse pl-5 sm:pl-10" : "pr-5 sm:pr-10", startsGroup ? "mt-5 first:mt-0" : "mt-1.5")}>
        <div className="size-10 shrink-0">
          {startsGroup && <AgentAvatar interactive="live" avatar={member?.metadata?.avatar ?? defaultAgentAvatar} nodeId={nodeId} className="!size-full [&_.agent-avatar-object]:brightness-110 [&_.agent-avatar-object]:saturate-150" />}
        </div>
        <div className={cn("flex min-w-0 flex-col gap-1.5", fromPeer ? "items-end" : "items-start")}>
          {startsGroup && <span className="max-w-full truncate px-1 text-sm font-semibold text-muted">{name}</span>}
          <MarkdownRenderer text={text} imageAltOnly onOpenLink={openLink}
            className={cn("markdown-body prose prose-sm max-w-full break-words rounded-[19px] px-3.5 py-2.5 leading-relaxed prose-p:my-2 prose-table:my-0",
              fromPeer ? "rounded-tr-md bg-ink/10" : "rounded-tl-md bg-surface ring-1 ring-inset ring-divider")} />
        </div>
      </li>;
    })}
  </ol>;
}
