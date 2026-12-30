import { useRef } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { formatRelativeTime } from "@/shared/lib/time";
import { AgentAvatar } from "./AgentAvatar";
import { avatarStatus, useAgentActivityStatus } from "./agent-status";
import { defaultAgentAvatar } from "./avatar-options";

export function AgentSidebarRow({ agent, active, selectedStatus, computerAvailable, onSelect }: {
  agent: AppProtocol.AgentSummary;
  active: boolean;
  computerAvailable?: boolean;
  selectedStatus?: import("./agent-status").AgentActivityStatus;
  onSelect: (ref: AppProtocol.AgentRef) => void;
}) {
  const interaction = useRef<HTMLButtonElement>(null);
  const status = useAgentActivityStatus(agent.conversationSessionId);
  const timestamp = agent.activity ? agent.activity.lastActivityAt * 1000 : undefined;
  return <button aria-current={active ? "page" : undefined} className={`agent-list-row ${active ? "is-active" : ""}`} onClick={() => onSelect(agent.agentRef)} ref={interaction} type="button">
    <AgentAvatar interactive="live" interactionRef={interaction} avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-9" nodeId={agent.agentRef.nodeId} status={avatarStatus(agent, status, computerAvailable, selectedStatus)} />
    <span className="min-w-0 flex-1">
      <span className="flex items-baseline gap-1.5">
        <span className="min-w-0 flex-1 truncate text-[13px] font-medium">{agent.name}</span>
        {timestamp ? <time className="shrink-0 text-[11px] text-muted" dateTime={new Date(timestamp).toISOString()}>{formatRelativeTime(timestamp)}</time> : null}
      </span>
    </span>
  </button>;
}
