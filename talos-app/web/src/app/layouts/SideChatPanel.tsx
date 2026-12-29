import type { ModelSelection, UserPermissionMode } from "@talos/sdk-browser";
import { MessageCirclePlus, Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  buildQueuedInput, buildSessionInputHistory, ChatComposer, type ChatComposerProps, modelInfoForRef, modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort,
  cancelActiveTurn, sideChatWindow, supportedAttachmentKinds, useChildTranscript, useModelsQuery, useSessionMessageQueue, useSessionQuery, useSideChats, useSideQuestion, useStartMain,
} from "@/features/chat";
import { AttachmentSessionContext } from "@/shared/api/attachment-session";
import { SessionUserActionDock } from "@/pages/chat/SessionUserActionDock";
import { useAppStore } from "@/shared/store/app-store";
import { workspaceOwnerKey } from "@/shared/store/workspace-state";
import type { WorkspaceWindow } from "@/shared/store/workspace-window";
import { Button } from "@/shared/ui/Button";
import { ChildTranscript } from "./SubagentsPanel";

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
        <StartMain tab={props.window} answer={answer} />
        {pending && <div className="px-3"><SessionUserActionDock sessionId={id} nodeId={nodeId} action={pending} turnId={turnId} /></div>}
      </Discussion>
    </div>
  </>;
}

function StartMain({ tab, answer }: { tab: SideTab; answer: string }) {
  const { t } = useTranslation("chat");
  const { idle, start } = useStartMain(tab.sessionId, tab.nodeId, tab.id);
  const [draft, setDraft] = useState<string>();
  const [state, setState] = useState<"ready" | "sending" | "uncertain">("ready");
  const busy = state === "sending";
  if (draft === undefined) return idle && answer ? (
    <Button variant="ghost" className="mx-3 shrink-0 self-end px-3 py-1.5 text-xs" onClick={() => setDraft(answer)}>
      {t("sideDecision.review")}
    </Button>
  ) : null;
  const send = async () => {
    setState("sending");
    try {
      await start(draft.trim());
      setDraft(undefined);
      setState("ready");
    } catch {
      setState("uncertain");
    }
  };
  return <section className="mx-3 shrink-0 rounded-xl border border-divider bg-card p-3">
    <label className="block text-xs font-medium text-ink">{t("sideDecision.summary")}
      <textarea value={draft} rows={3} disabled={busy} onChange={event => setDraft(event.target.value)}
        className="mt-2 block max-h-40 w-full resize-y rounded-lg border border-border bg-surface p-2 text-sm font-normal outline-none focus:ring-2 focus:ring-brand" />
    </label>
    <p role="status" className="my-2 text-xs text-muted">
      {state === "uncertain" ? t("sideDecision.uncertain") : idle ? t("sideDecision.idle") : t("sideDecision.blocked")}
    </p>
    <div className="flex justify-end gap-1">
      <Button className="px-3 py-1.5 text-xs" variant="ghost" disabled={busy} onClick={() => { setDraft(undefined); setState("ready"); }}>{t("sideDecision.cancel")}</Button>
      <Button className="px-3 py-1.5 text-xs" disabled={busy || !idle || !draft.trim()} onClick={() => void send()}>{t("sideDecision.send")}</Button>
    </div>
  </section>;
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
    const frame = requestAnimationFrame(() => composer.current?.querySelector("textarea")?.focus({ preventScroll: true }));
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
