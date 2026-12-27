import { useContext } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { ChevronRight, Info, MessagesSquare, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { AgentConversationContext, AgentNames, systemNoticeMessage } from "@/shared/i18n/systemNoticeMessage";
import { MessageAttachments } from "./MessageAttachments";

/** Independent product notices remain visible outside turn activity. */
export function SystemNotice({ notice }: { notice: AppProtocol.AgentSystemNotice }) {
  const { t } = useTranslation("agents");
  const agentNames = useContext(AgentNames);
  const agent = useContext(AgentConversationContext);
  if (notice.content.type === "primaryOutcome") {
    const { kind, fileIds, requestId, agentIds } = notice.content.data;
    if (kind === "reply") return fileIds?.length ? <MessageAttachments fileIds={fileIds} /> : null;
    if (kind === "handoff" || kind === "activity") {
      if (!agent || !requestId) return null;
      const peers = agentIds.filter(id => id !== agent.agentId);
      if (!peers.length) return null;
      const name = agentNames.get(peers[0]) ?? t("member");
      const label = kind === "activity"
        ? t("peerActivity", { names: peers.map(id => agentNames.get(id) ?? t("member")).join(", ") })
        : peers.length === 1 ? t("contacted", { name }) : t("contactedMany", { count: peers.length });
      return <button type="button" className="inline-flex max-w-full items-center gap-2 rounded-lg px-1.5 py-1 text-xs text-muted hover:bg-hover hover:text-ink"
        onClick={event => agent.openExchange(requestId, event.currentTarget)}>
        <MessagesSquare size={14} aria-hidden className="shrink-0" />
        <span className="truncate">{label}</span>
        <ChevronRight size={14} aria-hidden className="shrink-0" />
      </button>;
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
