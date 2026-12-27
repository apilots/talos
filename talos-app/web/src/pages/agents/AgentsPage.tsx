import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { ArrowLeft, ChevronRight, Pencil, Plus, X } from "lucide-react";
import { useLocation, useNavigate, useParams, useSearchParams } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { AgentAvatar, AgentSidebar, AgentEditorDialog, AgentDetails, AgentTransferDialog, MoveTeamDialog, TeamCreateDialog, defaultAgentAvatar, agentPath, useAgentProgress, useAgent, useAgents, useAgentSummary, useAgentTeams } from "@/features/agents";
import { useComputer, useComputers, useProductScope } from "@/features/computers";
import { isSessionNotFound, useSessionQuery } from "@/features/chat";
import { AgentChatHome } from "@/pages/chat/AgentChatHome";
import { ChatSessionContent } from "@/pages/chat/ChatSessionPage";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Dialog, DialogContent, DialogTitle, AlertDialog, AlertDialogContent, AlertDialogTitle, AlertDialogDescription, AlertDialogCancel } from "@/shared/ui/Dialog";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { Button } from "@/shared/ui/Button";

export function AgentsPage() {
  const scope = useProductScope();
  return <AgentsWorkspace key={scope} />;
}
function AgentsWorkspace() {
  const { t } = useTranslation("agents");
  const computers = useComputers();
  const cache = useQueryClient();
  const { nodeId, agentId } = useParams();
  const [search] = useSearchParams();
  const navigate = useNavigate();
  const [editor, setEditor] = useState<"create" | "edit" | "copy">();
  const location = useLocation();
  const routinesRequested = (location.state as { tab?: string } | null)?.tab === "routines";
  const [detailsOpen, setDetailsOpen] = useState(routinesRequested);
  useEffect(() => {
    if (routinesRequested) setDetailsOpen(true);
  }, [routinesRequested, location.key]);
  const [wide, setWide] = useState(() => window.matchMedia("(min-width: 1280px)").matches);
  const [deleting, setDeleting] = useState(false);
  const [creatingTeam, setCreatingTeam] = useState(false);
  const [transfer, setTransfer] = useState<"handoff" | "merge">();
  const [moveTeamOpen, setMoveTeamOpen] = useState(false);
  const detailsTrigger = useRef<HTMLButtonElement>(null);
  const detailsPanel = useRef<HTMLElement>(null);
  const createTrigger = useRef<HTMLButtonElement>(null);
  const ref = nodeId && agentId ? { nodeId, agentId } : undefined;
  const [filter, setFilter] = useState("all");
  const [teamId, setTeamId] = useState("all");
  const defaultRecipientTeam = useRef<string | undefined>(undefined);
  const [query, setQuery] = useState("");
  const activeTeamNode = filter !== "all" ? filter : (computers.localNode?.nodeId ?? (computers.nodes.length === 1 ? computers.nodes[0].nodeId : undefined));
  const teamsQuery = useAgentTeams(activeTeamNode, Boolean(activeTeamNode) || !computers.list.isPending);
  const teams = teamsQuery.data?.data ?? [];
  const agentsEnabled = filter !== "all" || !computers.list.isPending;
  const selectedTeamNode = teams.find(team => team.teamId === teamId)?.nodeId;
  const agents = useAgents(filter === "all" ? selectedTeamNode : filter, query, agentsEnabled, computers.nodes, teamId);
  const allListed = agents.data?.pages.flatMap(page => page.data) ?? [];
  const leader = agents.data?.pages[0]?.data.find(entry => entry.role === "leader");
  useEffect(() => {
    if (!defaultRecipientTeam.current || defaultRecipientTeam.current !== teamId || !agents.isSuccess) return;
    defaultRecipientTeam.current = undefined;
    if (!agentId && leader?.teamId === teamId) void navigate(agentPath(leader.agentRef));
  }, [agentId, agents.isSuccess, leader, navigate, teamId]);
  const listed = allListed.find(entry => entry.agentRef.nodeId === nodeId && entry.agentRef.agentId === agentId);
  const summary = useAgentSummary(listed ? undefined : ref);
  const agent = listed ?? summary.data ?? undefined;
  const selectedTeams = useAgentTeams(nodeId, Boolean(nodeId && nodeId !== activeTeamNode));
  const detailTeams = nodeId && nodeId !== activeTeamNode ? selectedTeams.data?.data ?? [] : teams;
  const localComputer = computers.localNode?.nodeId === nodeId ? computers.localNode : undefined;
  const computerDetail = useComputer(localComputer ? undefined : nodeId, computers.nodes.find(computer => computer.nodeId === nodeId));
  const computer = localComputer ?? computerDetail.data;
  const reachable = Boolean(computer?.available);
  const detail = useAgent(ref, reachable);
  const sessionId = agent?.conversationSessionId ?? undefined;
  const progress = useAgentProgress(sessionId);
  const available = Boolean(agent?.conversationSessionId && agent.available && agent.enabled && !detail.error);
  const computerAvailability = computers.list.data
    ? JSON.stringify(computers.nodes
      .map(({ nodeId, available }) => [nodeId, available] as const)
      .sort(([left], [right]) => left.localeCompare(right)))
    : undefined;
  const localAvailability = computers.localNode?.available;
  const previousAvailability = useRef<{ directory?: string; local?: boolean }>({});
  useEffect(() => {
    const previous = previousAvailability.current;
    const directoryChanged = computerAvailability !== undefined && previous.directory !== undefined
      && previous.directory !== computerAvailability;
    const localChanged = localAvailability !== undefined && previous.local !== undefined
      && previous.local !== localAvailability;
    previousAvailability.current = {
      directory: computerAvailability ?? previous.directory,
      local: localAvailability ?? previous.local,
    };
    if (!directoryChanged && !localChanged) return;
    void cache.invalidateQueries({ queryKey: ["talos", computers.scope, "agents"] });
    void cache.invalidateQueries({ queryKey: ["talos", computers.scope, "agent-summary"] });
  }, [cache, computerAvailability, computers.scope, localAvailability]);
  useEffect(() => {
    const media = window.matchMedia("(min-width: 1280px)");
    const resize = () => {
      if (detailsPanel.current?.contains(document.activeElement)) detailsTrigger.current?.focus();
      setDetailsOpen(false);
      setWide(media.matches);
    };
    media.addEventListener("change", resize);
    return () => media.removeEventListener("change", resize);
  }, []);
  function select(target: AppProtocol.AgentRef) { setDetailsOpen(false); void navigate(agentPath(target)); }
  function closeDetails() {
    setDetailsOpen(false);
    if (detailsPanel.current?.contains(document.activeElement)) detailsTrigger.current?.focus();
  }
  const names = new Map(allListed.filter(entry => entry.agentRef.nodeId === nodeId).map(entry => [entry.agentRef.agentId, entry.name]));
  if (agent) names.set(agent.agentRef.agentId, agent.name);
  const detailContent = agent ? <AgentDetails initialTab={routinesRequested ? "routines" : "activity"} inheritedSessionIds={detail.data?.inheritedSessionIds ?? undefined} progress={progress} active={detailsOpen} agent={agent} computer={computer} key={JSON.stringify([agent.agentRef, location.key])} onHandoff={() => setTransfer("handoff")} onMerge={agent.teamId ? () => setTransfer("merge") : undefined} onMoveTeam={() => setMoveTeamOpen(true)} teams={detailTeams} /> : null;
  const panelActions = <div className="flex items-center justify-between"><button aria-label={t("edit")} className="agent-control" disabled={!detail.data || Boolean(detail.error)} onClick={() => setEditor("edit")} type="button"><Pencil aria-hidden size={17} /></button><button aria-label={t("close")} className="agent-control" onClick={closeDetails} type="button"><X aria-hidden size={17} /></button></div>;
  return <div className="agents-layout" data-selected={Boolean(agentId)}>
    <AgentSidebar selectedStatus={progress.status} agents={agents} computers={computers} filter={filter} onCreateTeam={() => setCreatingTeam(true)} setFilter={next => { setFilter(next); setTeamId("all"); }} setTeamId={next => {
      defaultRecipientTeam.current = !agentId && next !== "all" ? next : undefined;
      setQuery("");
      setTeamId(next);
    }} teamId={teamId} teams={teams} query={query} setQuery={setQuery} createRef={createTrigger} onCreate={() => setEditor("create")} onSelect={select} selected={ref} />
    <AgentNames.Provider value={names}><main aria-label={t("title")} className="agents-main">
      {agent ? <div className="agents-content" data-details-open={detailsOpen}><div className="agents-conversation">
        <header className="agent-conversation-header"><button aria-controls={wide ? "agent-details" : undefined} aria-expanded={detailsOpen} aria-haspopup={wide ? undefined : "dialog"} className="agent-name-pill" onClick={() => setDetailsOpen(open => !open)} ref={detailsTrigger} type="button"><AgentAvatar status={progress.status} avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-6" nodeId={agent.agentRef.nodeId} interactionRef={detailsTrigger} /><span className="truncate font-medium">{agent.name}</span><ChevronRight aria-hidden className="agent-name-chevron" size={14} /></button><button className="agent-control absolute left-2 md:hidden" onClick={() => void navigate("/agents")} type="button" aria-label={t("back")}><ArrowLeft aria-hidden size={16} /></button></header>
        {detail.error ? <p role="alert" className="px-6 py-2 text-xs text-danger">{userVisibleErrorMessage(detail.error, t("loadFailed"))}</p> : null}
        {sessionId ? <AgentConversation agent={agent} executionAvailable={available} key={sessionId} sessionId={sessionId} /> : <p className="flex flex-1 items-center justify-center p-8 text-center text-sm text-muted">{t("conversationNotCreated")}</p>}</div>{wide ? <aside aria-hidden={!detailsOpen} inert={!detailsOpen} aria-label={t("details")} className="agents-details" id="agent-details" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); closeDetails(); } }} ref={detailsPanel}><div className="agents-details-inner">{panelActions}{detailContent}</div></aside> : null}
        {!wide && detailsOpen ? <DetailsDialog trigger={detailsTrigger} onClose={closeDetails} title={agent.name}>{panelActions}{detailContent}</DetailsDialog> : null}
      </div> : <div className="flex flex-1 flex-col items-center justify-center gap-4 p-8 text-center">{summary.error ? <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(summary.error, t("loadFailed"))}</p> : summary.isFetching && ref ? <p className="text-xs text-muted">{t("loading")}</p> : <><AgentAvatar avatar={defaultAgentAvatar} className="!size-14 opacity-25" /><h2 className="text-sm text-muted">{t("chooseAgent")}</h2><Button onClick={() => setEditor("create")} variant="secondary"><Plus aria-hidden size={14} />{t("newAgent")}</Button></>}</div>}
    </main></AgentNames.Provider>
    {editor && (editor === "create" || detail.data) ? <AgentEditorDialog duplicate={editor === "copy"} key={editor} initialNodeId={selectedTeamNode ?? (filter !== "all" ? filter : search.get("computerId") ?? undefined)} initialTeamId={teamId} teams={teams} onClose={() => setEditor(undefined)} onCopy={editor === "edit" ? () => setEditor("copy") : undefined} onDelete={editor === "edit" ? () => { setEditor(undefined); setDeleting(true); } : undefined} onSaved={saved => { setEditor(undefined); select(saved.summary.agentRef); }} value={editor === "create" ? undefined : detail.data} /> : null}
    {deleting && detail.data ? <DeleteDialog agent={detail.data} fallback={createTrigger} onClose={() => setDeleting(false)} onDeleted={() => { setDeleting(false); void navigate("/agents"); }} /> : null}
    {creatingTeam ? <TeamCreateDialog nodeId={activeTeamNode} onClose={() => setCreatingTeam(false)} onCreated={team => { setCreatingTeam(false); setTeamId(team.teamId); }} /> : null}
    {transfer && agent ? <AgentTransferDialog key={JSON.stringify(agent.agentRef)} source={agent} mode={transfer} onClose={() => setTransfer(undefined)} onDone={target => { setTransfer(undefined); select(target); }} /> : null}
    {moveTeamOpen && agent ? <MoveTeamDialog agent={agent} onClose={() => setMoveTeamOpen(false)} onDone={() => setMoveTeamOpen(false)} teams={detailTeams} /> : null}
  </div>;
}
function AgentConversation({ agent, sessionId, executionAvailable }: { agent: AppProtocol.AgentSummary; sessionId: string; executionAvailable: boolean }) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const session = useSessionQuery(sessionId, true);
  const { nodeId, agentId } = agent.agentRef;
  const [firstTurnSent, setFirstTurnSent] = useState(false);
  const matchesAgent = session.data?.boundAgentId === agentId && session.data.nodeId === nodeId;
  const lastActivity = matchesAgent ? session.data?.lastActivity : undefined;
  const previousActivity = useRef<number>(undefined);
  const refreshCatalog = useCallback(() => {
    void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] });
    void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary", { nodeId, agentId }] });
  }, [agentId, cache, nodeId, scope]);
  useEffect(() => {
    if (lastActivity === undefined) return;
    const previous = previousActivity.current;
    previousActivity.current = lastActivity;
    if (previous !== undefined && previous !== lastActivity) refreshCatalog();
  }, [lastActivity, refreshCatalog]);
  function refreshStartedConversation() {
    setFirstTurnSent(true);
    void session.refetch();
    refreshCatalog();
  }
  const awaitingSession = firstTurnSent && session.isPending;
  if (isSessionNotFound(session.error) || awaitingSession) {
    return <div className="flex min-h-0 flex-1 flex-col" inert={awaitingSession}>
      <AgentChatHome agent={agent} executionAvailable={executionAvailable} onStarted={refreshStartedConversation} />
    </div>;
  }
  if (session.error) return <p role="alert" className="p-6 text-sm text-danger">{userVisibleErrorMessage(session.error, t("sessionsFailed"))}</p>;
  if (!session.data) return <p className="p-6 text-xs text-muted">{t("loading")}</p>;
  if (!matchesAgent) return <p role="alert" className="p-6 text-sm text-danger">{t("bindingMismatch")}</p>;
  return <ChatSessionContent composerPlaceholder={t("messageAgent", { name: agent.name })} agentRef={agent.agentRef} executionAvailable={executionAvailable} sessionId={sessionId} />;
}
function DetailsDialog({ children, onClose, title, trigger }: { children: React.ReactNode; onClose: () => void; title: string; trigger: RefObject<HTMLButtonElement | null> }) {
  const restore = useDialogFocusReturn(trigger);
  return <Dialog open onOpenChange={open => { if (!open) onClose(); }}><DialogContent aria-describedby={undefined} className="max-h-[90vh] max-w-sm overflow-auto" onCloseAutoFocus={restore}><DialogTitle className="sr-only">{title}</DialogTitle>{children}</DialogContent></Dialog>;
}
function DeleteDialog({ agent, onClose, onDeleted, fallback }: { agent: AppProtocol.AgentInfo; onClose: () => void; onDeleted: () => void; fallback: RefObject<HTMLButtonElement | null> }) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const restore = useDialogFocusReturn(fallback);
  const remove = useMutation({ mutationFn: async () => {
    await (await getTalosClient({ nodeId: agent.summary.agentRef.nodeId })).agents.delete({ agentRef: agent.summary.agentRef, expectedDefinitionRevision: agent.definition.definitionRevision });
  }, onSuccess: () => { void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] }); void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary"] }); onDeleted(); } });
  return <AlertDialog open onOpenChange={open => { if (!open && !remove.isPending) onClose(); }}><AlertDialogContent onCloseAutoFocus={restore}><AlertDialogTitle>{t("deleteTitle", { name: agent.summary.name })}</AlertDialogTitle><AlertDialogDescription>{t("deleteDescription")}</AlertDialogDescription>{remove.error ? <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(remove.error, t("deleteFailed"))}</p> : null}<div className="mt-5 flex justify-end gap-2"><AlertDialogCancel disabled={remove.isPending} onClick={onClose}>{t("cancel")}</AlertDialogCancel><Button disabled={remove.isPending} onClick={() => remove.mutate()} variant="danger">{t("delete")}</Button></div></AlertDialogContent></AlertDialog>;
}
