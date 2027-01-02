import type { ModelSelection, UserPermissionMode } from "@talos/sdk-browser";
import { MessageCirclePlus, Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  buildQueuedInput, buildSessionInputHistory, ChatComposer, type ChatComposerProps, modelInfoForRef, modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort,
  cancelActiveTurn, sideChatWindow, supportedAttachmentKinds, useChildTranscript, useModelsQuery, useSessionMessageQueue, useSessionQuery, useSideChats, useSideQuestion, useActiveTurnQuery, useSessionDraft,
} from "@/features/chat";
import { AttachmentSessionContext } from "@/shared/api/attachment-session";
import { SessionUserActionDock } from "@/pages/chat/SessionUserActionDock";
import { useAppStore } from "@/shared/store/app-store";
import { workspaceOwnerKey } from "@/shared/store/workspace-state";
import type { WorkspaceWindow } from "@/shared/store/workspace-window";
import { Button } from "@/shared/ui/Button";
import { ChildTranscript } from "./SubagentsPanel";
import { SideMainStatus } from "./SideMainStatus";

type SideTab = Extract<WorkspaceWindow, { kind: "sideChat" }>;
interface Props { window: SideTab; visible: boolean; projectId?: string }

export function SideChatPanel(props: Props) {
  const { sessionId, nodeId, draft } = props.window;
  const { data: root } = useSessionQuery(sessionId, false);
  const { t } = useTranslation("chat");
  if (!root || root.nodeId !== nodeId || root.providerKind !== "kernel" || root.sessionKind !== "standard" || root.boundAgentId) {
    return <p className="p-4 text-sm text-muted">{t("sideChat.unavailable")}</p>;
  }
  return <AttachmentSessionContext.Provider value={sessionId}>
    {draft ? <Discussion {...props} projectId={root.projectId ?? undefined} initialModel={root.modelSelection} initialMode={root.effectiveMode ?? undefined} />
      : <SavedDiscussion {...props} projectId={root.projectId ?? undefined} />}
  </AttachmentSessionContext.Provider>;
}

function SavedDiscussion(props: Props) {
  const { id, nodeId, sessionId } = props.window;
  const sides = useSideChats(sessionId, nodeId, false);
  const saved = sides.data?.pages.flatMap(page => page.data).find(side => side.sessionId === id);
  // A restored tab may be beyond the first page loaded by the Session composer.
  const { fetchNextPage, hasNextPage, isFetching, isError } = sides;
  useEffect(() => {
    if (props.visible && !saved && hasNextPage && !isFetching && !isError) void fetchNextPage();
  }, [props.visible, saved, hasNextPage, isFetching, isError, fetchNextPage]);
  const streaming = useAppStore(state => state.streams[id]?.isStreaming);
  const queue = useSessionMessageQueue(id, props.visible && !streaming, nodeId);
  const transcript = useChildTranscript(id, nodeId, queue);
  const { t } = useTranslation("chat");
  const unavailable = transcript.active.isError || transcript.history.isError;
  const turnId = transcript.observedTurnId;
  const pending = useAppStore(state => state.streams[id]?.pendingUserAction);
  const followLatest = useRef<(() => void) | null>(null);
  const inputHistory = useMemo(() => buildSessionInputHistory(transcript.history.data, undefined), [transcript.history.data]);
  const latest = transcript.history.data?.data.at(-1)?.result;
  const answer = !turnId && latest?.status === "completed" ? latest.result.messages
    .filter(message => message.role === "agent" && message.status === "completed")
    .flatMap(message => message.blocks.flatMap(({ content }) =>
      content.type === "assistantText" && content.data.phase === "finalAnswer" ? [content.data.text] : []))
    .join("\n") : "";
  return <>
    {unavailable && <div className="p-4 text-sm text-muted">
      <p>{t("sideChat.unavailable")}</p>
      <Button variant="ghost" onClick={() => { void transcript.active.refetch(); void transcript.history.refetch(); }}>{t("subagents.retry")}</Button>
    </div>}
    <div hidden={unavailable} className="h-full min-h-0">
      <Discussion {...props} queue={queue} pending={Boolean(pending)} inputHistory={inputHistory} initialModel={saved?.modelSelection} initialMode={saved?.effectiveMode} onSubmit={() => followLatest.current?.()} visible={props.visible && !unavailable} turnId={turnId}
        loading={unavailable || transcript.history.isPending || transcript.active.isPending}>
        {!unavailable && <ChildTranscript followLatest={followLatest} sessionId={id} streaming={Boolean(turnId)} transcript={transcript} />}
        {answer && <AddToMainDraft sessionId={sessionId} answer={answer} />}
        {pending && <div className="px-3"><SessionUserActionDock sessionId={id} nodeId={nodeId} action={pending} turnId={turnId} /></div>}
      </Discussion>
    </div>
  </>;
}

function AddToMainDraft({ sessionId, answer }: { sessionId: string; answer: string }) {
  const { t } = useTranslation("chat");
  const { draftKey, draft, setDraft } = useSessionDraft(sessionId);
  const streaming = useAppStore(state => state.streams[sessionId]?.isStreaming);
  const pending = useAppStore(state => state.composerRequests[draftKey]);
  const parent = useActiveTurnQuery(sessionId, !streaming);
  if (streaming || pending || !parent.isSuccess || parent.data.activeTurn) return null;
  // Keep a leading slash in model output from turning into a composer command.
  const text = answer.trimStart().startsWith("/") ? `> ${answer}` : answer;
  if (draft === text || draft.endsWith(`\n\n${text}`)) return null;
  return <Button variant="ghost" className="mx-3 shrink-0 self-end px-3 py-1.5 text-xs" onClick={event => {
    setDraft(draft ? `${draft}\n\n${text}` : text);
    if (event.currentTarget.closest('dialog[data-presentation="modal"]')) useAppStore.getState().setWorkspaceOpen(false);
  }}>{t("sideChat.addToDraft")}</Button>;
}

function Discussion({ window: tab, visible, children, turnId, loading, initialModel, initialMode, inputHistory, projectId, onSubmit, queue, pending }: Props & {
  queue?: ReturnType<typeof useSessionMessageQueue>; pending?: boolean;
  initialMode?: UserPermissionMode; onSubmit?: () => void;
  inputHistory?: ChatComposerProps["inputHistory"];
  children?: React.ReactNode; turnId?: string; loading?: boolean; initialModel?: ModelSelection;
}) {
  const { t } = useTranslation("chat");
  const { id, sessionId, nodeId } = tab;
  const ask = useSideQuestion(sessionId, nodeId, tab.draft ? undefined : id);
  const { data: catalog } = useModelsQuery(nodeId, undefined, "kernel");
  const [override, setOverride] = useState<ModelSelection>();
  const selection = override ?? initialModel;
  const [permission, setPermission] = useState<UserPermissionMode>();
  const [text, setText] = useState("");
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState(false);
  const composer = useRef<HTMLDivElement>(null);
  const focus = useAppStore(state => state.workspaceFocusRevision);
  useEffect(() => {
    if (!visible || loading) return;
    const frame = requestAnimationFrame(() => {
      // A saved tab can finish loading after the user has resumed typing elsewhere.
      if (document.activeElement?.matches("textarea, input, [contenteditable=true]")) return;
      composer.current?.querySelector("textarea")?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [visible, loading, focus]);
  const send: ChatComposerProps["onSend"] = async attachments => {
    const question = text.trim();
    if (!question && !attachments.length) return;
    const owner = useAppStore.getState().workspaceOwner;
    if (owner?.context.kind !== "session" || owner.context.sessionId !== sessionId) return;
    const fileIds = attachments.map(file => file.fileId);
    if (turnId && queue) {
      await queue.add(buildQueuedInput(question, { fileIds }));
    } else {
      const turn = await ask(question, { modelSelection: override, userPermissionMode: permission, fileIds });
      if (tab.draft) useAppStore.getState().bindSideChat(workspaceOwnerKey(owner), id, turn.sessionId, question.slice(0, 64) || t("sideChat.title"));
      setPermission(undefined);
      setOverride(current => current === override ? undefined : current);
    }
    onSubmit?.();
    setText(value => value === text ? "" : value);
    setError(false);
  };
  const stop = async () => {
    if (!turnId || stopping) return;
    setStopping(true);
    setError(false);
    try {
      const outcome = await cancelActiveTurn(id, turnId, nodeId);
      setError(outcome.type === "cleanupUnconfirmed");
    } catch {
      setError(true);
    } finally {
      setStopping(false);
    }
  };
  return <div className="flex h-full min-h-0 flex-col">
    <header className="flex h-11 shrink-0 items-center justify-between gap-2 px-4 text-xs text-muted">
      <span>{t("sideChat.private")}</span>
      <Button variant="ghost" className="size-7 p-0" aria-label={t("sideChat.create")}
        onClick={() => useAppStore.getState().openWorkspaceWindow(sideChatWindow(sessionId, nodeId))}><Plus size={16} /></Button>
    </header>
    {children ?? <div className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
      <MessageCirclePlus size={26} className="text-muted" strokeWidth={1.6} />
      <h2 className="font-medium text-ink">{t("sideChat.title")}</h2>
      <p className="text-sm text-muted">{t("sideChat.hint")}</p>
    </div>}
    <div ref={composer} className="shrink-0 p-3">
      {visible && <SideMainStatus key={sessionId} sessionId={sessionId} />}
      {error && <p className="mb-2 text-sm text-danger" role="alert">{t("sideChat.error")}</p>}
      <ChatComposer inputLabel={t("sideChat.placeholder")} compact inputHistory={inputHistory} nodeId={nodeId} placeholder={t("sideChat.placeholder")}
        draft={text} onDraftChange={setText} onSend={send} onCancel={() => void stop()}
        disabled={loading} isStreaming={Boolean(turnId)} isCancelling={stopping}
        messageQueue={queue && {
          ...queue, activeTurnId: turnId, canStart: !turnId && !pending, canSteer: !pending,
          start: async messageId => { const result = await queue.start(messageId); onSubmit?.(); return result; },
        }}
        models={modelPickerOptions(catalog?.models)}
        selectedModel={selection && modelRefKey(selection.modelRef)}
        reasoningLevel={selection && reasoningLevelForEffort(selection.reasoningEffort)}
        onModelChange={key => setOverride(modelSelectionForRef(catalog?.models, modelRefForKey(key)))}
        onReasoningLevelChange={level => setOverride(modelSelectionForRef(catalog?.models, selection?.modelRef, level))}
        defaultPermissionMode={catalog?.defaultPermissionMode} permissionModes={catalog?.permissionModes}
        permissionMode={permission ?? initialMode} permissionModeDisabled={Boolean(loading || turnId)}
        onPermissionModeChange={mode => setPermission(mode ?? catalog?.defaultPermissionMode)}
        supportedAttachmentKinds={supportedAttachmentKinds(catalog?.agentInput ?? modelInfoForRef(catalog?.models, selection?.modelRef)?.input)}
        showProjectSelector={false} projects={[]} activeProjectId={projectId ?? ""} onProjectChange={() => undefined} />
    </div>
  </div>;
}
