import { Pencil, Send } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useSideDecision } from "@/features/chat";
import { Button } from "@/shared/ui/Button";

type Props = { sessionId: string; nodeId: string; sideId: string; answer: string };
type Phase = "closed" | "checking" | "blocked" | "ready" | "sending" | "uncertain" | "sent" | "unavailable";

// Only the owner's submitted text can request delivery. A suggestion in a model
// reply can supply a draft, never an instruction to send it.
function requestedSummary(text: string, answer: string, proposal?: string) {
  const explicit = /^(?:请|帮我)?(?:发给|发送给|发送到|同步给|同步到)主会话[：:]\s*(.+)$/u.exec(text)
    ?? /^send to (?:the )?main (?:chat|session):\s*(.+)$/i.exec(text);
  if (explicit) return explicit[1].trim();
  if (/^(?:请|帮我)?(?:把|将)?(?:(?:刚才|上面|这个|这条|这段|最后)(?:的)?)?(?:结论|决定|决策|建议|方案|消息|回复|这段话)?(?:发给|发送给|发送到|同步给|同步到)主会话[。！!]?$/u.test(text)
    || /^send (?:this|that|the (?:decision|conclusion)) to (?:the )?main (?:chat|session)[.!]?$/i.test(text)) {
    return proposal ?? answer.trim();
  }
}

export function useSideDecisionPanel({ sessionId, nodeId, sideId, answer }: Props) {
  const { t } = useTranslation("chat");
  const { checkParent, share } = useSideDecision(sessionId, nodeId, sideId);
  const [draft, setDraft] = useState<string>();
  const [phase, setPhase] = useState<Phase>("closed");
  const [parent, setParent] = useState<string | null>(null);
  const [pendingCommand, setPendingCommand] = useState(false);
  const [handled, setHandled] = useState<string>();
  const proposal = /(?:^|\n)(?:建议同步给主会话|Suggested message to main)[：:][ \t]*(.+)$/i.exec(answer.trim())?.[1].trim();
  const busy = phase === "checking" || phase === "sending";
  const deliver = async (summary: string, target: string | null) => {
    setPhase("sending");
    try {
      await share(summary, target);
      setDraft(undefined);
      setHandled(answer);
      setPhase("sent");
    } catch {
      setPhase("uncertain");
    }
  };
  const review = async (summary: string, direct = false) => {
    setPendingCommand(false);
    setDraft(summary);
    setPhase("checking");
    try {
      const target = await checkParent();
      if (target === undefined) {
        setPhase("blocked");
        return;
      }
      setParent(target);
      if (direct && target !== null) await deliver(summary, target);
      else setPhase("ready");
    } catch {
      setPhase("unavailable");
    }
  };
  const sendIfRequested = async (question: string) => {
    const summary = requestedSummary(question, answer, proposal);
    if (summary === undefined) return false;
    if (busy || draft !== undefined) {
      setPendingCommand(true);
      return "pending";
    }
    await review(summary, Boolean(summary));
    return true;
  };
  const confirmable = phase === "ready" || phase === "uncertain" || phase === "sending";
  const suggest = proposal && handled !== answer && draft === undefined;
  if (phase === "closed" || phase === "sent") {
    const panel = <div className="flex shrink-0 flex-wrap items-center justify-end gap-2 px-3">
      {phase === "sent" && handled === answer && <span role="status" className="text-xs text-muted">{t("sideDecision.sent")}</span>}
      {suggest && <span className="w-full text-right text-xs text-muted">{t("sideDecision.suggest")}</span>}
      <Button variant="ghost" className="gap-1.5 text-xs" onClick={() => void review(draft ?? proposal ?? answer)}>
        {suggest ? <Pencil size={13} aria-hidden="true" /> : <Send size={13} aria-hidden="true" />}{t(suggest ? "sideDecision.edit" : "sideDecision.review")}
      </Button>
      {suggest && <Button className="px-3 py-1.5 text-xs" onClick={() => void review(proposal, true)}>
        {t("sideDecision.send")}
      </Button>}
    </div>;
    return { panel, sendIfRequested };
  }
  const panel = <section aria-label={t("sideDecision.review")} className="mx-3 shrink-0 rounded-xl border border-divider bg-card p-3">
    <label className="block text-xs font-medium text-ink">{t("sideDecision.summary")}
      <textarea value={draft ?? ""} rows={3} disabled={busy} onChange={event => setDraft(event.target.value)}
        className="mt-2 block max-h-40 w-full resize-y rounded-lg border border-border bg-surface p-2 text-sm font-normal outline-none focus:ring-2 focus:ring-brand" />
    </label>
    <p role="status" className="my-2 text-xs text-muted">
      {phase === "checking" ? t("sideDecision.checking") : phase === "blocked" ? t("sideDecision.blocked")
        : phase === "unavailable" ? t("sideDecision.unavailable") : phase === "uncertain" ? t("sideDecision.uncertain")
        : parent ? t("sideDecision.running") : t("sideDecision.idle")}
    </p>
    {pendingCommand && <p role="alert" className="mb-2 text-xs text-muted">{t("sideDecision.pending")}</p>}
    <div className="flex flex-wrap justify-end gap-1">
      <Button className="px-3 py-1.5 text-xs" variant="ghost" disabled={busy} onClick={() => { setHandled(answer); setDraft(undefined); setPhase("closed"); }}>{t("sideDecision.cancel")}</Button>
      {(!confirmable || phase === "uncertain") && <Button className="px-3 py-1.5 text-xs" variant="secondary" disabled={busy} onClick={() => void review(draft ?? "")}>{t("sideDecision.refresh")}</Button>}
      {confirmable && <Button className="px-3 py-1.5 text-xs" disabled={busy || !draft?.trim()} onClick={() => draft && void deliver(draft.trim(), parent)}>
        {t("sideDecision.send")}
      </Button>}
    </div>
  </section>;
  return { panel, sendIfRequested };
}
