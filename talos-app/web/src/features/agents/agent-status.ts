import { useDelegations } from "./useDelegations";
import { primaryProgress } from "@/features/chat";
import { useMemo } from "react";
import { useSessionHistoryQuery, useSessionQuery } from "../chat/hooks/useChatQueries";
import type { AppProtocol } from "@talos/sdk-core";
import { useAppStore } from "@/shared/store/app-store";
import type { StreamSessionState } from "@/shared/types/ui";

export type AgentActivityStatus = "idle" | "thinking" | "working" | "waiting";

function hasRunningTool(stream?: StreamSessionState): boolean {
  if (!stream) return false;
  return stream.blocks.some((block) => {
    if (block.kind === "tool") return block.status === "running";
    if (block.kind !== "timeline") return false;
    return block.items.some(
      (item) => item.kind === "tool_call" && (item.status === "running" || item.status === "queued"),
    );
  });
}

/** Derive accessible Agent activity from existing live stream and active turn state. */
export function deriveAgentActivityStatus({
  stream,
  activeTurn,
  hasActiveWork = false,
}: {
  stream?: StreamSessionState;
  activeTurn?: AppProtocol.ActiveTurnSnapshot | null;
  hasActiveWork?: boolean;
}): AgentActivityStatus {
  if (
    stream?.pendingUserAction?.state === "pending" ||
    activeTurn?.state === "waitingForInput" ||
    activeTurn?.pendingInput?.type === "userAction"
  ) {
    return "waiting";
  }

  const runningTool = hasRunningTool(stream);
  const streaming = Boolean(
    stream?.isStreaming ||
      stream?.connectionState === "awaiting" ||
      stream?.connectionState === "reconnecting" ||
      stream?.connectionState === "cancelling",
  );

  if (streaming && !runningTool) {
    return "thinking";
  }
  if (activeTurn && !stream && !hasActiveWork) {
    return "thinking";
  }
  if (runningTool || hasActiveWork || Boolean(activeTurn)) {
    return "working";
  }
  return "idle";
}

export function useAgentActivityStatus(
  sessionId?: string | null,
  options?: {
    activeTurn?: AppProtocol.ActiveTurnSnapshot | null;
    hasActiveWork?: boolean;
  },
): AgentActivityStatus {
  const stream = useAppStore((state) => (sessionId ? state.streams[sessionId] : undefined));
  return deriveAgentActivityStatus({
    stream,
    activeTurn: options?.activeTurn,
    hasActiveWork: options?.hasActiveWork,
  });
}

// Observe the same chronological history as chat without opening another subscription.
export function useAgentProgress(sessionId?: string, agent?: AppProtocol.AgentRef) {
  const { data } = useSessionHistoryQuery(sessionId ?? "", false);
  const progress = useMemo(() => primaryProgress(data), [data]);
  const status = useAgentActivityStatus(sessionId, { hasActiveWork: progress.work.size > 0 });
  // The handoff can predate the loaded history. Check once on selection, then follow live delegations.
  const { data: session } = useSessionQuery(sessionId ?? "", false);
  const primary = agent && session?.sessionKind === "primary" && session.nodeId === agent.nodeId &&
    session.boundAgentId === agent.agentId && session.id === sessionId ? session : undefined;
  const delegations = useDelegations(primary?.nodeId ?? "", primary?.id ?? "",
    [...progress.work.values()].map(entry => entry.id));
  const waiting = delegations.branches.isSuccess
    ? delegations.branches.data.filter(item => item.waitingSessionIds?.length) : [];
  return { ...progress, delegations, waiting, status: waiting.length ? "waiting" as const : status };
}
