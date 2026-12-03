import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Monitor } from "lucide-react";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { useComputer, useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { FileLibrary } from "@/features/files/FileLibrary";
import { AgentAvatar } from "./AgentAvatar";
import { AgentProviderLogo, agentProviderName } from "./AgentProviderLogo";
import { defaultAgentAvatar } from "./avatar-options";
import { useSessionQuery } from "@/features/chat";
import { useActiveTurnQuery } from "@/features/chat/hooks/useChatQueries";

export function AgentDetails({ agent, definition, active }: { active: boolean; agent: AppProtocol.AgentSummary; definition?: AppProtocol.AgentDefinitionInfo }) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const [tab, setTab] = useState<"activity" | "library">("activity");
  const session = useSessionQuery(agent.conversationSessionId ?? "", active && Boolean(agent.conversationSessionId));
  const computer = useComputer(agent.agentRef.nodeId);
  const activeTurn = useActiveTurnQuery(agent.conversationSessionId ?? "", active && Boolean(session.data));
  const running = activeTurn.data?.activeTurn;
  const input = running?.messages.find(message => message.messageId === running.initialMessageId);
  const task = input?.blocks.flatMap(({ content }) => content.type === "userContent" && content.data.type === "text" ? [content.data.text] : []).join(" ");
  const entries = running && session.data ? [{ id: session.data.id, title: task || session.data.title }] : [];
  const stop = useMutation({
    mutationFn: async (sessionId: string) => {
      const client = await getTalosClient({ sessionId, nodeId: agent.agentRef.nodeId });
      const { activeTurn } = await client.sessions.activeTurn({ sessionId });
      if (activeTurn) await client.sessions.cancel({ identity: activeTurn.identity });
    },
    onSuccess: () => cache.invalidateQueries({ queryKey: ["talos", scope, "sessions"] }),
  });
  return <>
    <div className="flex flex-col items-center gap-4 pb-6 pt-5"><AgentAvatar avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-16" nodeId={agent.agentRef.nodeId} /><h2 className="max-w-full truncate text-sm font-medium">{agent.name}</h2></div>
    <div className="agent-detail-tabs" role="tablist" aria-label={t("details")}>{(["activity", "library"] as const).map(item => <button aria-controls={`agent-panel-${item}`} aria-selected={tab === item} id={`agent-tab-${item}`} key={item} onClick={() => setTab(item)} role="tab" tabIndex={tab === item ? 0 : -1} type="button" onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") { const next = tab === "activity" ? "library" : "activity"; setTab(next); document.getElementById(`agent-tab-${next}`)?.focus(); } }}>{t(item)}</button>)}</div>
    {tab === "activity" ? <section aria-labelledby="agent-tab-activity" id="agent-panel-activity" role="tabpanel" className="space-y-6">
      <div>{!entries.length ? <p className="py-4 text-center text-xs text-muted">{t("noActivity")}</p> : null}{entries.map(session => <div className="flex items-center gap-3 border-b border-divider py-3" key={session.id}><span className="size-1.5 shrink-0 rounded-full bg-success" /><span className="min-w-0 flex-1 truncate text-xs">{session.title}</span><button className="rounded-lg border border-border px-2 py-1 text-[11px] hover:bg-hover disabled:opacity-40" disabled={stop.isPending || !agent.available} onClick={() => stop.mutate(session.id)} type="button">{t("stop")}</button></div>)}{stop.error ? <p role="alert" className="py-2 text-xs text-danger">{userVisibleErrorMessage(stop.error, t("stopFailed"))}</p> : null}</div>
      <div><p className="mb-2 text-[11px] text-muted">{t("computer")}</p><div className="flex items-center gap-3 rounded-xl border border-border p-3 text-xs"><Monitor aria-hidden className="text-muted" size={15} /><span className="min-w-0 flex-1"><span className="block truncate">{computer.data?.displayName ?? agent.agentRef.nodeId}</span><span className="mt-1 block text-[10px] text-muted">{t(agent.available ? "available" : "offline")}</span></span></div></div>
      <div><p className="mb-2 text-[11px] text-muted">{t("provider")}</p><div className="flex items-center gap-3 rounded-xl border border-border p-3 text-xs"><AgentProviderLogo provider={agent.providerKind} /><span className="flex-1"><span className="block">{agentProviderName(agent.providerKind)}</span><span className="mt-1 block text-[10px] text-muted">{t(agent.available ? "available" : "unavailable")}</span></span></div></div>
      {definition?.instructions ? <details className="border-t border-divider pt-4 text-xs"><summary className="cursor-pointer text-muted">{t("instructions")}</summary><p className="mt-3 whitespace-pre-wrap leading-6">{definition.instructions}</p></details> : null}

    </section> : <section aria-labelledby="agent-tab-library" id="agent-panel-library" role="tabpanel"><FileLibrary active={active} nodeId={agent.agentRef.nodeId} sessionId={agent.conversationSessionId ?? ""} available={agent.available} unavailableLabel={t("offline")} /></section>}
  </>;
}
