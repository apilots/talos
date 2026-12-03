import { useRef } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { formatRelativeTime } from "@/shared/lib/time";
import { AgentAvatar } from "./AgentAvatar";
import { defaultAgentAvatar } from "./avatar-options";

export function AgentSidebarRow({ agent, active, onSelect }: {
  agent: AppProtocol.AgentSummary;
  active: boolean;
  onSelect: (ref: AppProtocol.AgentRef) => void;
}) {
  const interaction = useRef<HTMLButtonElement>(null);
  const timestamp = agent.activity ? agent.activity.lastActivityAt * 1000 : undefined;
  return <button aria-current={active ? "page" : undefined} className={`agent-list-row ${active ? "is-active" : ""}`} onClick={() => onSelect(agent.agentRef)} ref={interaction} type="button">
    <AgentAvatar interactionRef={interaction} avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-9" nodeId={agent.agentRef.nodeId} />
    <span className="min-w-0 flex-1">
      <span className="flex items-baseline gap-2"><span className="min-w-0 flex-1 truncate text-[13px] font-medium">{agent.name}</span>{timestamp ? <time className="shrink-0 text-[11px] text-muted" dateTime={new Date(timestamp).toISOString()}>{formatRelativeTime(timestamp)}</time> : null}</span>
      <span className="mt-1 block truncate text-xs text-muted">{agent.activity?.preview || "\u00a0"}</span>
    </span>
  </button>;
}
