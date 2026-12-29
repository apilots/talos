import { MessageCirclePlus, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChatComposer, sideChatWindow, stopSideChat, useChildTranscript, useSessionQuery, useSideQuestion } from "@/features/chat";
import { useAppStore } from "@/shared/store/app-store";
import { workspaceOwnerKey } from "@/shared/store/workspace-state";
import type { WorkspaceWindow } from "@/shared/store/workspace-window";
import { Button } from "@/shared/ui/Button";
import { useSideDecisionPanel } from "./SideDecision";
import { ChildTranscript } from "./SubagentsPanel";

type SideTab = Extract<WorkspaceWindow, { kind: "sideChat" }>;
interface Props { window: SideTab; visible: boolean }

export function SideChatPanel(props: Props) {
  const { sessionId, nodeId, draft } = props.window;
  const { data: root } = useSessionQuery(sessionId, false);
  const { t } = useTranslation("chat");
  if (!root || root.nodeId !== nodeId || root.providerKind !== "kernel" || root.sessionKind !== "standard" || root.boundAgentId) {
    return <p className="p-4 text-sm text-muted">{t("sideChat.unavailable")}</p>;
  }
  return draft ? <Discussion {...props} /> : <SavedDiscussion {...props} />;
}

function SavedDiscussion(props: Props) {
  const { id, nodeId } = props.window;
  const transcript = useChildTranscript(id, nodeId);
  const { t } = useTranslation("chat");
  const unavailable = transcript.active.isError || transcript.history.isError;
  const turnId = transcript.observedTurnId;
  const latest = transcript.history.data?.data.at(-1)?.result;
  const answer = !turnId && latest?.status === "completed" ? latest.result.messages
    .filter(message => message.role === "agent" && message.status === "completed")
    .flatMap(message => message.blocks.flatMap(({ content }) =>
      content.type === "assistantText" && content.data.phase === "finalAnswer" ? [content.data.text] : []))
    .join("\n") : "";
  const decision = useSideDecisionPanel({ sessionId: props.window.sessionId, nodeId, sideId: id, answer });
  return <>
    {unavailable && <div className="p-4 text-sm text-muted">
      <p>{t("sideChat.unavailable")}</p>
      <Button variant="ghost" onClick={() => { void transcript.active.refetch(); void transcript.history.refetch(); }}>{t("subagents.retry")}</Button>
    </div>}
    <div hidden={unavailable} className="h-full min-h-0">
      <Discussion {...props} visible={props.visible && !unavailable} turnId={turnId}
        sendIfRequested={decision.sendIfRequested} loading={unavailable || transcript.history.isPending || transcript.active.isPending}>
        {!unavailable && <ChildTranscript sessionId={id} streaming={Boolean(turnId)} transcript={transcript} />}
        {decision.panel}
      </Discussion>
    </div>
  </>;
}

function Discussion({ window: tab, visible, children, turnId, loading, sendIfRequested }: Props & {
  sendIfRequested?: ReturnType<typeof useSideDecisionPanel>["sendIfRequested"];
  children?: React.ReactNode; turnId?: string; loading?: boolean;
}) {
  const { t } = useTranslation("chat");
  const { id, sessionId, nodeId } = tab;
  const ask = useSideQuestion(sessionId, nodeId, tab.draft ? undefined : id);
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
  const send = async () => {
    const question = text.trim();
    if (!question || turnId) return;
    const owner = useAppStore.getState().workspaceOwner;
    if (owner?.context.kind !== "session" || owner.context.sessionId !== sessionId) return;
    const direct = await sendIfRequested?.(question);
    if (direct === "pending") return;
    if (!direct) {
      const turn = await ask(question);
      if (tab.draft) useAppStore.getState().bindSideChat(workspaceOwnerKey(owner), id, turn.sessionId, question.slice(0, 64));
    }
    setText(value => value === text ? "" : value);
    setError(false);
  };
  const stop = async () => {
    if (!turnId || stopping) return;
    setStopping(true);
    setError(false);
    try {
      await stopSideChat(sessionId, nodeId, { sessionId: id, turnId });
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
      <ChatComposer textOnly compact nodeId={nodeId} placeholder={t("sideChat.placeholder")}
        draft={text} onDraftChange={setText} onSend={send} onCancel={() => void stop()}
        disabled={loading} isStreaming={Boolean(turnId)} isCancelling={stopping} submitDisabled={Boolean(turnId)}
        attachmentsDisabled showProjectSelector={false} projects={[]} models={[]} activeProjectId="" onProjectChange={() => undefined} />
    </div>
  </div>;
}
