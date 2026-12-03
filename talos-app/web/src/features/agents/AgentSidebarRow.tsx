import { skipToken, useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { chatKeys, useConnectionKey } from "@/features/chat/hooks/chat-query-keys";
import type { SessionDetail } from "@/shared/api/product-queries";
import { formatRelativeTime } from "@/shared/lib/time";
import { AgentAvatar } from "./AgentAvatar";
import { defaultAgentAvatar } from "./avatar-options";

export function AgentSidebarRow({ agent, active, onSelect }: {
  agent: AppProtocol.AgentSummary;
  active: boolean;
  onSelect: (ref: AppProtocol.AgentRef) => void;
}) {
  const scope = useConnectionKey();
  const sessionId = agent.conversationSessionId ?? "";
  // Observe the existing conversation cache without fetching every bot's history.
  const session = useQuery<SessionDetail>({ queryKey: chatKeys.session(scope, sessionId, agent.agentRef.nodeId), queryFn: skipToken });
  const history = useQuery<AppProtocol.SessionHistoryResponse>({ queryKey: chatKeys.sessionHistory(scope, sessionId, agent.agentRef.nodeId), queryFn: skipToken });
  const latest = history.data?.data.at(-1);
  const preview = latest?.result.result.messages.slice().reverse().map(message => message.blocks.flatMap(({ content }) => {
    if (content.type === "assistantText") return [content.data.text];
    if (content.type === "userContent" && content.data.type === "text") return [content.data.text];
    return [];
  }).join(" ")).find(text => text.trim()) ?? session.data?.session.title;
  const timestamp = session.data?.session.lastActivity ?? latest?.completedAt ?? (agent.metadata ? agent.metadata.updatedAt * 1000 : undefined);
  return <button aria-current={active ? "page" : undefined} className={`flex w-full items-center gap-3 rounded-xl px-3 py-3 text-left hover:bg-hover focus-visible:outline focus-visible:outline-brand ${active ? "bg-selected" : ""}`} onClick={() => onSelect(agent.agentRef)} type="button">
    <AgentAvatar avatar={agent.metadata?.avatar ?? defaultAgentAvatar} className="!size-9" nodeId={agent.agentRef.nodeId} />
    <span className="min-w-0 flex-1">
      <span className="flex items-baseline gap-2"><span className="min-w-0 flex-1 truncate text-sm font-medium">{agent.name}</span>{timestamp ? <time className="shrink-0 text-[10px] text-muted" dateTime={new Date(timestamp).toISOString()}>{formatRelativeTime(timestamp)}</time> : null}</span>
      <span className="mt-1 block truncate text-xs text-muted">{preview || "\u00a0"}</span>
    </span>
  </button>;
}
