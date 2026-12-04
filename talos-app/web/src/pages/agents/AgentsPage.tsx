import { useEffect, useRef, useState, type RefObject } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { TalosApiError, type AppProtocol } from "@talos/sdk-core";
import { ArrowLeft, ChevronRight, Pencil, Plus, X } from "lucide-react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { AgentAvatar, AgentSidebar, AgentEditorDialog, AgentDetails, defaultAgentAvatar, agentPath, useAgent, useAgents, useAgentSummary } from "@/features/agents";
import { useProductScope } from "@/features/computers";
import { useSessionQuery } from "@/features/chat";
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
  const { nodeId, agentId } = useParams();
  const [search] = useSearchParams();
  const navigate = useNavigate();
  const [editor, setEditor] = useState<"create" | "edit" | "copy">();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [wide, setWide] = useState(() => window.matchMedia("(min-width: 1280px)").matches);
  const [deleting, setDeleting] = useState(false);
  const detailsTrigger = useRef<HTMLButtonElement>(null);
  const detailsPanel = useRef<HTMLElement>(null);
  const createTrigger = useRef<HTMLButtonElement>(null);
  const ref = nodeId && agentId ? { nodeId, agentId } : undefined;
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const agents = useAgents(filter === "all" ? undefined : filter, query);
  const listed = agents.data?.pages.flatMap(page => page.data).find(entry => entry.agentRef.nodeId === nodeId && entry.agentRef.agentId === agentId);
  const summary = useAgentSummary(listed ? undefined : ref);
  const agent = listed ?? summary.data ?? undefined;
  const detail = useAgent(ref, Boolean(agent?.available));
  const sessionId = agent?.conversationSessionId ?? undefined;
  const available = Boolean(agent?.conversationSessionId && agent.available && agent.enabled && !detail.error);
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
  const detailContent = agent ? <AgentDetails active={detailsOpen} agent={agent} definition={detail.data?.definition} key={JSON.stringify(agent.agentRef)} /> : null;
  const panelActions = <div className="flex items-center justify-between"><button aria-label={t("edit")} className="agent-control" disabled={!detail.data || Boolean(detail.error)} onClick={() => setEditor("edit")} type="button"><Pencil aria-hidden size={17} /></button><button aria-label={t("close")} className="agent-control" onClick={closeDetails} type="button"><X aria-hidden size={17} /></button></div>;
  return <div className="agents-layout" data-selected={Boolean(agentId)}>
    <AgentSidebar agents={agents} filter={filter} setFilter={setFilter} query={query} setQuery={setQuery} createRef={createTrigger} onCreate={() => setEditor("create")} onSelect={select} selected={ref} />
    <main aria-label={t("title")} className="agents-main">
      {agent ? <div className="agents-content" data-details-open={detailsOpen}><div className="agents-conversation">
        <header className="agent-conversation-header"><button aria-controls={wide ? "agent-details" : undefined} aria-expanded={detailsOpen} aria-haspopup={wide ? undefined : "dialog"} className="agent-name-pill" onClick={() => setDetailsOpen(open => !open)} ref={detailsTrigger} type="button"><AgentAvatar avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-6" nodeId={agent.agentRef.nodeId} interactionRef={detailsTrigger} /><span className="truncate font-medium">{agent.name}</span><ChevronRight aria-hidden className="agent-name-chevron" size={14} /></button><button className="agent-control absolute left-2 md:hidden" onClick={() => void navigate("/agents")} type="button" aria-label={t("back")}><ArrowLeft aria-hidden size={16} /></button></header>
        {detail.error ? <p role="alert" className="px-6 py-2 text-xs text-danger">{userVisibleErrorMessage(detail.error, t("loadFailed"))}</p> : null}
        {sessionId ? <AgentConversation agent={agent} executionAvailable={available} key={sessionId} sessionId={sessionId} /> : <p className="flex flex-1 items-center justify-center p-8 text-center text-sm text-muted">{t("conversationNotCreated")}</p>}</div>{wide ? <aside aria-hidden={!detailsOpen} inert={!detailsOpen} aria-label={t("details")} className="agents-details" id="agent-details" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); closeDetails(); } }} ref={detailsPanel}><div className="agents-details-inner">{panelActions}{detailContent}</div></aside> : null}
        {!wide && detailsOpen ? <DetailsDialog trigger={detailsTrigger} onClose={closeDetails} title={agent.name}>{panelActions}{detailContent}</DetailsDialog> : null}
      </div> : <div className="flex flex-1 flex-col items-center justify-center gap-4 p-8 text-center">{summary.error ? <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(summary.error, t("loadFailed"))}</p> : summary.isFetching && ref ? <p className="text-xs text-muted">{t("loading")}</p> : <><AgentAvatar avatar={defaultAgentAvatar} className="!size-14 opacity-25" /><h2 className="text-sm text-muted">{t("chooseAgent")}</h2><Button onClick={() => setEditor("create")} variant="secondary"><Plus aria-hidden size={14} />{t("newAgent")}</Button></>}</div>}
    </main>
    {editor && (editor === "create" || detail.data) ? <AgentEditorDialog duplicate={editor === "copy"} key={editor} initialNodeId={search.get("computerId") ?? undefined} onClose={() => setEditor(undefined)} onCopy={editor === "edit" ? () => setEditor("copy") : undefined} onDelete={editor === "edit" ? () => { setEditor(undefined); setDeleting(true); } : undefined} onSaved={saved => { setEditor(undefined); select(saved.summary.agentRef); }} value={editor === "create" ? undefined : detail.data} /> : null}
    {deleting && detail.data ? <DeleteDialog agent={detail.data} fallback={createTrigger} onClose={() => setDeleting(false)} onDeleted={() => { setDeleting(false); void navigate("/agents"); }} /> : null}
  </div>;
}
function AgentConversation({ agent, sessionId, executionAvailable }: { agent: AppProtocol.AgentSummary; sessionId: string; executionAvailable: boolean }) {
  const { t } = useTranslation("agents");
  const session = useSessionQuery(sessionId);
  if (session.error instanceof TalosApiError && (session.error.code === "resourceNotFound" || session.error.code === "sessionNotFound")) return <AgentChatHome agent={agent} executionAvailable={executionAvailable} onStarted={() => { void session.refetch(); }} />;
  if (session.error) return <p role="alert" className="p-6 text-sm text-danger">{userVisibleErrorMessage(session.error, t("sessionsFailed"))}</p>;
  if (!session.data) return <p className="p-6 text-xs text-muted">{t("loading")}</p>;
  if (session.data.agentId !== agent.agentRef.agentId || session.data.nodeId !== agent.agentRef.nodeId) return <p role="alert" className="p-6 text-sm text-danger">{t("bindingMismatch")}</p>;
  return <ChatSessionContent composerPlaceholder={t("messageAgent", { name: agent.name })} agentRef={agent.agentRef} executionAvailable={executionAvailable} sessionId={sessionId} />;
}
function DetailsDialog({ children, onClose, title, trigger }: { children: React.ReactNode; onClose: () => void; title: string; trigger: RefObject<HTMLButtonElement | null> }) {
  const restore = useDialogFocusReturn(trigger);
  return <Dialog open onOpenChange={open => { if (!open) onClose(); }}><DialogContent aria-describedby={undefined} className="max-h-[90vh] max-w-sm overflow-auto" onCloseAutoFocus={restore}><DialogTitle className="sr-only">{title}</DialogTitle>{children}</DialogContent></Dialog>;
}
function DeleteDialog({ agent, onClose, onDeleted, fallback }: { agent: AppProtocol.PersonalAgentInfo; onClose: () => void; onDeleted: () => void; fallback: RefObject<HTMLButtonElement | null> }) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const restore = useDialogFocusReturn(fallback);
  const remove = useMutation({ mutationFn: async () => {
    const result = await (await getTalosClient({ service: "server" })).agents.delete({ agentRef: agent.summary.agentRef, expectedDefinitionRevision: agent.definition.definitionRevision });
    if (result.error) throw new TalosApiError(result.error);
  }, onSuccess: () => { void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] }); void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary"] }); onDeleted(); } });
  return <AlertDialog open onOpenChange={open => { if (!open && !remove.isPending) onClose(); }}><AlertDialogContent onCloseAutoFocus={restore}><AlertDialogTitle>{t("deleteTitle", { name: agent.summary.name })}</AlertDialogTitle><AlertDialogDescription>{t("deleteDescription")}</AlertDialogDescription>{remove.error ? <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(remove.error, t("deleteFailed"))}</p> : null}<div className="mt-5 flex justify-end gap-2"><AlertDialogCancel disabled={remove.isPending} onClick={onClose}>{t("cancel")}</AlertDialogCancel><Button disabled={remove.isPending} onClick={() => remove.mutate()} variant="danger">{t("delete")}</Button></div></AlertDialogContent></AlertDialog>;
}
