import { useRef } from "react";
import { formatAgentQualifiedName, type AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { formatRelativeTime } from "@/shared/lib/time";
import { AgentAvatar } from "./AgentAvatar";
import { useAgentActivityStatus } from "./agent-status";
import { defaultAgentAvatar } from "./avatar-options";

export function AgentSidebarRow({ agent, active, selectedStatus, computerName, qualifyName = false, onSelect }: {
  agent: AppProtocol.AgentSummary;
  active: boolean;
  selectedStatus?: import("./agent-status").AgentActivityStatus;
  computerName?: string;
  qualifyName?: boolean;
  onSelect: (ref: AppProtocol.AgentRef) => void;
}) {
  const { t } = useTranslation("agents");
  const interaction = useRef<HTMLButtonElement>(null);
  const status = useAgentActivityStatus(agent.conversationSessionId);
  const timestamp = agent.activity ? agent.activity.lastActivityAt * 1000 : undefined;
  const label = qualifyName && computerName ? formatAgentQualifiedName(agent.name, computerName) : agent.name;
  return <button aria-current={active ? "page" : undefined} className={`agent-list-row ${active ? "is-active" : ""}`} onClick={() => onSelect(agent.agentRef)} ref={interaction} type="button">
    <AgentAvatar interactionRef={interaction} avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-9" nodeId={agent.agentRef.nodeId} status={selectedStatus ?? status} />
    <span className="min-w-0 flex-1">
      <span className="flex items-baseline gap-1.5">
        <span className="min-w-0 flex-1 truncate text-[13px] font-medium">{label}</span>
        {agent.role === "leader" ? <span className="shrink-0 rounded bg-surface px-1.5 py-0.5 text-[10px] font-medium text-muted">{t("leader")}</span> : null}
        {timestamp ? <time className="shrink-0 text-[11px] text-muted" dateTime={new Date(timestamp).toISOString()}>{formatRelativeTime(timestamp)}</time> : null}
      </span>
      {computerName && !qualifyName && <span className="mt-1 block truncate text-xs text-muted">{computerName}</span>}
    </span>
  </button>;
}
