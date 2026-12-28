import { useContext } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { ArrowLeftRight, ArrowRight, ChevronRight, Info, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { AgentConversationContext, AgentNames, systemNoticeMessage } from "@/shared/i18n/systemNoticeMessage";
import { MessageAttachments } from "./MessageAttachments";

/** Independent product notices remain visible outside turn activity. */
export function SystemNotice({ notice, occurredAt }: { notice: AppProtocol.AgentSystemNotice; occurredAt?: number }) {
  const { t, i18n } = useTranslation("agents");
  const agentNames = useContext(AgentNames);
  const agent = useContext(AgentConversationContext);
  if (notice.content.type === "primaryOutcome") {
    const { kind, fileIds, requestId, agentIds } = notice.content.data;
    if (kind === "reply") return fileIds?.length ? <MessageAttachments fileIds={fileIds} /> : null;
    if (kind === "handoff" || kind === "activity") {
      if (!agent || !requestId) return null;
      const peers = [...new Set(agentIds)].filter(id => id && id !== agent.agentId);
      if (!peers.length) return null;
      const Arrow = kind === "handoff" ? ArrowRight : ArrowLeftRight;
      const date = occurredAt ? new Date(occurredAt * 1000) : undefined;
      const time = date?.toLocaleTimeString(i18n.resolvedLanguage, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
      const source = agentNames.get(agent.agentId) ?? t("member");
      return <div className="flex flex-col items-center">
        {peers.map(peerId => <button key={peerId} type="button"
          aria-label={[source, kind === "handoff" ? "→" : "↔", agentNames.get(peerId) ?? t("member"), time].join(" ")}
          className="inline-flex min-h-10 max-w-full items-center justify-center gap-2 rounded-xl px-3 text-[13px] text-muted hover:bg-hover hover:text-ink"
          onClick={event => agent.openExchange({ requestId, peerId, date }, event.currentTarget)}>
          <span className="truncate">{source}</span>
          <Arrow size={15} aria-hidden className="shrink-0" />
          <span className="truncate">{agentNames.get(peerId) ?? t("member")}</span>
          {date && <time dateTime={date.toISOString()} className="shrink-0 tabular-nums">{time}</time>}
          <ChevronRight size={14} aria-hidden className="shrink-0" />
        </button>)}
      </div>;
    }
  }
  const Icon = notice.level === "info" ? Info : TriangleAlert;
  const color = notice.level === "error" ? "text-danger" : "text-muted";
  return (
    <div role={notice.level === "info" ? "status" : "alert"} data-notice-level={notice.level}
      className={`flex items-start gap-2 px-1 py-2 text-sm leading-6 ${color}`}>
      <Icon aria-hidden="true" className="mt-1 shrink-0" size={14} />
      <p className="min-w-0 whitespace-pre-wrap break-words">{systemNoticeMessage(notice, agentNames)}</p>
    </div>
  );
}
