import { useContext, useRef, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { ArrowLeft, ArrowRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { AgentConversationContext, AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

export function AgentExchangeView({ children, agentRef, sessionId, activeRequests }: {
  children: ReactNode;
  agentRef: AppProtocol.AgentRef;
  sessionId: string;
  activeRequests: ReadonlyMap<string, unknown>;
}) {
  const { t } = useTranslation("agents");
  const [requestId, setRequestId] = useState<string>();
  const trigger = useRef<HTMLButtonElement>(null);
  function openExchange(id: string, button: HTMLButtonElement) {
    trigger.current = button;
    setRequestId(id);
  }
  function close() {
    setRequestId(undefined);
    requestAnimationFrame(() => trigger.current?.focus({ preventScroll: true }));
  }
  return <AgentConversationContext.Provider value={{ agentId: agentRef.agentId, openExchange }}>
    <div className={requestId ? "hidden" : "contents"}>{children}</div>
    {requestId && <section aria-label={t("exchange")} className="mx-auto flex min-h-0 w-full max-w-3xl flex-1 flex-col px-5"
      onKeyDown={event => { if (event.key === "Escape") close(); }}>
      <button className="mb-3 flex items-center gap-2 self-start rounded-lg px-2 py-1.5 text-sm text-muted hover:bg-hover hover:text-ink"
        type="button" autoFocus onClick={close}><ArrowLeft size={15} aria-hidden />{t("backToChat")}</button>
      <ExchangeMessages agentId={agentRef.agentId} active={activeRequests.has(requestId)} nodeId={agentRef.nodeId} requestId={requestId} sessionId={sessionId} />
    </section>}
  </AgentConversationContext.Provider>;
}

function ExchangeMessages({ agentId, active, nodeId, sessionId, requestId }: {
  agentId: string; active: boolean; nodeId: string; sessionId: string; requestId: string;
}) {
  const { t } = useTranslation("agents");
  const names = useContext(AgentNames);
  const [selected, setSelected] = useState<string>();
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
  if (!messages.data?.length) return <p className="p-4 text-xs text-muted" role="status">{t(messages.isPending ? "loading" : "exchangeEmpty")}</p>;
  const peers = [...new Set(messages.data.map(m => m.sender === agentId ? m.recipient : m.sender))];
  const peer = selected && peers.includes(selected) ? selected : peers[0];
  const thread = messages.data.filter(m => m.sender === peer || m.recipient === peer);
  return <>
    {peers.length > 1 && <div className="mb-3 flex flex-wrap gap-1 px-2">
      {peers.map(id => <button type="button" key={id} aria-pressed={id === peer} onClick={() => setSelected(id)}
        className="rounded-full px-3 py-1 text-sm text-muted hover:bg-hover aria-pressed:bg-hover aria-pressed:text-ink">
        {names.get(id) ?? t("member")}
      </button>)}
    </div>}
    <ol key={peer} className="space-y-3 overflow-y-auto overscroll-contain px-2 pb-8">
    {thread.map(({ sender, recipient, text }, index) => <li key={index} className="space-y-1.5 py-3">
      <div className="flex items-center gap-2 text-xs font-medium">
        <span className="truncate">{names.get(sender) ?? t("member")}</span>
        <ArrowRight aria-hidden size={13} className="shrink-0 text-muted" />
        <span className="truncate text-muted">{names.get(recipient) ?? t("member")}</span>
      </div>
      <p className="whitespace-pre-wrap break-words text-sm leading-6">{text}</p>
    </li>)}
  </ol></>;
}
