import { useWorkspaceDoc } from "@/features/workspace-docs";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import { useState } from "react";
import { Monitor, Users } from "lucide-react";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { FileLibrary } from "@/features/files/FileLibrary";
import { AgentSessionActivity } from "./AgentSessionActivity";
import { AgentAvatar } from "./AgentAvatar";
import { AgentProviderLogo, agentProviderName } from "./AgentProviderLogo";
import { defaultAgentAvatar } from "./avatar-options";
import { isSessionNotFound, useSessionActions, useSessionQuery } from "@/features/chat";
import { useActiveTurnQuery } from "@/features/chat/hooks/useChatQueries";

export function AgentDetails({ agent, active, computer, teams, onHandoff, onMoveTeam }: {
  active: boolean;
  agent: AppProtocol.AgentSummary;
  computer?: Pick<AppProtocol.NodeInfo, "displayName" | "available">;
  teams?: AppProtocol.AgentTeam[];
  onHandoff?: () => void;
  onMoveTeam?: () => void;
}) {
  const { t } = useTranslation("agents");
  const [tab, setTab] = useState<"activity" | "library">("activity");
  const [memoryOpen, setMemoryOpen] = useState(false);
  const reachable = Boolean(computer?.available);
  const identity = useWorkspaceDoc("identity", agent.agentRef, active && reachable);
  const memory = useWorkspaceDoc("memory", agent.agentRef, active && reachable && memoryOpen);
  const native = agent.providerKind !== "kernel";
  const session = useSessionQuery(agent.conversationSessionId ?? "", active && Boolean(agent.conversationSessionId));
  const boundSession = session.data && session.data.id === agent.conversationSessionId &&
    session.data.boundAgentId === agent.agentRef.agentId && session.data.nodeId === agent.agentRef.nodeId
    ? session.data : undefined;
  const activeTurn = useActiveTurnQuery(agent.conversationSessionId ?? "", active && tab === "activity" && Boolean(boundSession));
  const running = boundSession && activeTurn.data?.activeTurn;
  const input = running?.messages.find(message => message.messageId === running.initialMessageId);
  const task = input?.blocks.flatMap(({ content }) => content.type === "userContent" && content.data.type === "text" ? [content.data.text] : []).join(" ");
  const { cancelTurn: stop } = useSessionActions(running?.identity.sessionId ?? "");
  const team = teams?.find(entry => entry.teamId === agent.teamId);
  const canMoveTeam = Boolean(onMoveTeam && teams && teams.length > 1 && agent.teamId);
  const canHandoff = Boolean(onHandoff && agent.role === "leader");
  return <>
    <div className="flex flex-col items-center gap-4 pb-6 pt-5"><AgentAvatar avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-16" nodeId={agent.agentRef.nodeId} /><h2 className="max-w-full truncate text-sm font-medium">{agent.name}</h2></div>
    <div className="agent-detail-tabs" role="tablist" aria-label={t("details")}>{(["activity", "library"] as const).map(item => <button aria-controls={`agent-panel-${item}`} aria-selected={tab === item} id={`agent-tab-${item}`} key={item} onClick={() => setTab(item)} role="tab" tabIndex={tab === item ? 0 : -1} type="button" onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") { const next = tab === "activity" ? "library" : "activity"; setTab(next); document.getElementById(`agent-tab-${next}`)?.focus(); } }}>{t(item)}</button>)}</div>
    {tab === "activity" ? <section aria-labelledby="agent-tab-activity" id="agent-panel-activity" role="tabpanel" className="space-y-6">
      <div>{running && session.data ? <div className="flex items-center gap-3 border-b border-divider py-3"><span className="size-1.5 shrink-0 rounded-full bg-success" /><span className="min-w-0 flex-1 truncate text-xs">{task || session.data.title}</span><button className="rounded-lg border border-border px-2 py-1 text-[11px] hover:bg-hover disabled:opacity-40" disabled={stop.isPending || !agent.available} onClick={() => stop.mutate(running.identity.turnId)} type="button">{t("stop")}</button></div> : native ? null : <p className="py-4 text-center text-xs text-muted">{t("noActivity")}</p>}{stop.error ? <p role="alert" className="py-2 text-xs text-danger">{userVisibleErrorMessage(stop.error, t("stopFailed"))}</p> : null}</div>
      {native && active && boundSession && reachable && agent.available && !activeTurn.isPending
        ? <AgentSessionActivity key={boundSession.id} agentId={agent.agentRef.agentId} sessionId={boundSession.id}
            nodeId={agent.agentRef.nodeId} lastCompletedEventSeq={activeTurn.data?.lastCompletedEventSeq} />
        : null}
      <div><p className="mb-2 text-[11px] text-muted">{t("computer")}</p><div className="flex items-center gap-3 rounded-xl border border-border p-3 text-xs"><Monitor aria-hidden className="text-muted" size={15} /><span className="min-w-0 flex-1"><span className="block truncate">{computer?.displayName ?? agent.agentRef.nodeId}</span><span className="mt-1 block text-[10px] text-muted">{t(reachable ? "available" : "offline")}</span></span></div></div>
      {team || agent.role ? <div>
        <p className="mb-2 text-[11px] text-muted">{t("team")}</p>
        <div className="rounded-xl border border-border p-3 text-xs">
          <div className="flex items-center gap-3">
            <Users aria-hidden className="text-muted" size={15} />
            <span className="min-w-0 flex-1">
              <span className="block truncate">{team?.name ?? agent.teamId}</span>
              {agent.role ? <span className="mt-1 block text-[10px] text-muted">{t(agent.role === "leader" ? "leader" : "member")}</span> : null}
            </span>
          </div>
          {canHandoff || canMoveTeam ? <div className="mt-3 flex flex-wrap gap-2 border-t border-divider pt-2.5">
            {canHandoff ? <button className="rounded-lg border border-border px-2.5 py-1 text-[11px] hover:bg-hover" onClick={onHandoff} type="button">{t("handoffLeadership")}</button> : null}
            {canMoveTeam ? <button className="rounded-lg border border-border px-2.5 py-1 text-[11px] hover:bg-hover" onClick={onMoveTeam} type="button">{t("moveTeam")}</button> : null}
          </div> : null}
        </div>
      </div> : null}
      <div><p className="mb-2 text-[11px] text-muted">{t("provider")}</p><div className="flex items-center gap-3 rounded-xl border border-border p-3 text-xs"><AgentProviderLogo provider={agent.providerKind} /><span className="flex-1"><span className="block">{agentProviderName(agent.providerKind)}</span><span className="mt-1 block text-[10px] text-muted">{t(!reachable ? "offline" : !agent.enabled ? "disabled" : agent.available ? "supported" : "unavailable")}</span></span></div></div>
      <details className="border-t border-divider pt-4 text-xs"><summary className="cursor-pointer text-muted">{t("identity")}</summary>{identity.error ? <p role="alert" className="mt-3 text-danger">{userVisibleErrorMessage(identity.error, t("loadFailed"))}</p> : <div className="mt-3"><MarkdownRenderer hideMetadata text={identity.data?.content ?? ""} className="markdown-body prose prose-sm max-w-none break-words text-xs [&_h1]:text-sm [&_h2]:text-xs [&_h3]:text-xs" /></div>}</details>
      <details open={memoryOpen} className="border-t border-divider pt-4 text-xs" onToggle={event => setMemoryOpen(event.currentTarget.open)}><summary className="cursor-pointer text-muted">{t("memory")}</summary><div className="mt-3 max-h-80 overflow-y-auto">{memory.error ? <p role="alert" className="text-danger">{userVisibleErrorMessage(memory.error, t("loadFailed"))}</p> : memory.isLoading ? <p className="text-muted">{t("loading")}</p> : memory.data?.content ? <MarkdownRenderer hideMetadata text={memory.data.content} className="markdown-body prose prose-sm max-w-none break-words text-xs [&_h1]:text-sm [&_h2]:text-xs [&_h3]:text-xs" /> : <p className="text-muted">{t("noMemory")}</p>}</div></details>

    </section> : <section aria-labelledby="agent-tab-library" id="agent-panel-library" role="tabpanel">
      {!reachable ? <p className="py-4 text-center text-xs text-muted">{t("offline")}</p>
        : !agent.conversationSessionId || (!agent.activity && !session.data && isSessionNotFound(session.error))
          ? <p role="status" className="py-4 text-center text-xs text-muted">{t("noFiles")}</p>
        : session.error ? <p role="alert" className="text-xs text-danger">{userVisibleErrorMessage(session.error, t("sessionsFailed"))}</p>
        : session.isPending ? <p role="status" className="text-xs text-muted">{t("loading")}</p>
        : !boundSession ? <p role="alert" className="text-xs text-danger">{t("bindingMismatch")}</p>
        : <FileLibrary active={active} nodeId={agent.agentRef.nodeId} sessionId={boundSession.id} available={reachable} />}
    </section>}
  </>;
}
