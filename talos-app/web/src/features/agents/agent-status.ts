import { useDelegations } from "./useDelegations";
import { primaryProgress } from "@/features/chat";
import { useEffect, useMemo, useRef, useState } from "react";
import { useActiveTurnQuery, useSessionHistoryQuery, useSessionQuery } from "../chat/hooks/useChatQueries";
import type { AppProtocol } from "@talos/sdk-core";
import { useAppStore } from "@/shared/store/app-store";
import type { StreamSessionState } from "@/shared/types/ui";

export const activityStatuses = [
  "idle", "thinking", "working", "waiting", "completed", "failed",
  "retrying", "queued", "collaborating", "paused", "offline",
] as const;
export type AgentActivityStatus = typeof activityStatuses[number];

export function avatarStatus(
  agent: Pick<AppProtocol.AgentSummary, "enabled" | "available">,
  live: AgentActivityStatus,
  computerAvailable = true,
  team?: AgentActivityStatus,
): AgentActivityStatus {
  if (!agent.enabled) return "paused";
  if (!agent.available || !computerAvailable) return "offline";
  if (live === "waiting" || (live !== "idle" && (team === "queued" || team === "completed"))) return live;
  return team ?? live;
}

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
  activeTurn: snapshot,
  hasActiveWork = false,
}: {
  stream?: StreamSessionState;
  activeTurn?: AppProtocol.ActiveTurnSnapshot | null;
  hasActiveWork?: boolean;
}): AgentActivityStatus {
  // A delayed snapshot must not revive an already settled turn or mask newer stream events.
  const activeTurn = snapshot && snapshot.lastEventSeq > (stream?.lastEventSeq ?? -1)
    ? snapshot : undefined;
  if (
    stream?.pendingUserAction?.state === "pending" ||
    activeTurn?.state === "waitingForInput" ||
    activeTurn?.pendingInput?.type === "userAction"
  ) {
    return "waiting";
  }

  if (stream?.connectionState === "cancelling" || activeTurn?.state === "cancelling" || activeTurn?.cancellationRequested) return "paused";
  if (stream?.connectionState === "reconnecting" || (stream?.connectionState === "awaiting" && stream.retryOfMessageId)) return "retrying";
  const streaming = Boolean(stream?.isStreaming || stream?.connectionState === "awaiting");
  if (streaming || activeTurn) return hasRunningTool(stream) ? "working" : "thinking";
  return hasActiveWork ? "working" : "idle";
}

const celebrationMs = 2600;

// Ignore events already present when a conversation is selected, and stale reconnect replay.
function useLiveOutcome(sessionId: string | null | undefined, outcome: StreamSessionState["lastOutcome"]) {
  const last = useRef({ sessionId, outcome });
  const [shown, setShown] = useState<StreamSessionState["lastOutcome"]>();
  useEffect(() => {
    const previous = last.current;
    last.current = { sessionId, outcome };
    if (!outcome || previous.sessionId !== sessionId) {
      setShown(undefined);
      return;
    }
    if (outcome === previous.outcome) return;
    if (Date.now() - outcome.occurredAt * 1000 > 10_000) return;
    setShown(outcome);
    const timer = window.setTimeout(() => setShown(undefined), outcome.status === "failed" ? 6000 : celebrationMs);
    return () => window.clearTimeout(timer);
  }, [sessionId, outcome]);
  return shown === outcome ? shown?.status : undefined;
}

export function useAgentActivityStatus(
  sessionId?: string | null,
  options?: {
    activeTurn?: AppProtocol.ActiveTurnSnapshot | null;
    hasActiveWork?: boolean;
  },
): AgentActivityStatus {
  const stream = useAppStore((state) => (sessionId ? state.streams[sessionId] : undefined));
  const outcome = useLiveOutcome(sessionId, stream?.lastOutcome);
  const status = deriveAgentActivityStatus({
    stream,
    activeTurn: options?.activeTurn,
    hasActiveWork: options?.hasActiveWork,
  });
  return status === "idle" && outcome ? outcome : status;
}

type Delegations = Extract<AppProtocol.SessionActivityResponse, { type: "delegations" }>;

// Only celebrate branches seen live in this Primary. A branch can also disappear
// on cancellation, replacement or failure, none of which constitutes success.
function useMemberCompletions(sessionId: string | undefined, snapshot?: Delegations) {
  const previous = useRef<Delegations | undefined>(undefined);
  const [until, setUntil] = useState(new Map<string, number>());
  useEffect(() => {
    previous.current = undefined;
    setUntil(new Map());
  }, [sessionId]);
  useEffect(() => {
    if (!snapshot) return;
    const last = previous.current;
    previous.current = snapshot;
    if (!last) return;
    const busy = new Set(snapshot.items.map(item => item.agentId));
    const completed = new Set(snapshot.completedIds);
    const finished = last.items.filter(item => completed.has(item.id) && !busy.has(item.agentId));
    const expires = Date.now() + celebrationMs;
    setUntil(current => {
      if (!finished.length && ![...current.keys()].some(id => busy.has(id))) return current;
      const next = new Map(current);
      for (const id of busy) next.delete(id);
      for (const item of finished) next.set(item.agentId, expires);
      return next;
    });
  }, [snapshot]);
  useEffect(() => {
    if (!until.size) return;
    const timer = window.setTimeout(() => {
      const now = Date.now();
      setUntil(current => new Map([...current].filter(([, end]) => end > now)));
    }, Math.min(...until.values()) - Date.now());
    return () => window.clearTimeout(timer);
  }, [until]);
  return until.keys();
}

// Observe the same chronological history as chat without opening another subscription.
export function useAgentProgress(sessionId?: string, agent?: AppProtocol.AgentRef) {
  const { data } = useSessionHistoryQuery(sessionId ?? "", false);
  const progress = useMemo(() => primaryProgress(data), [data]);
  // The handoff can predate the loaded history. Check once on selection, then follow live delegations.
  const { data: session } = useSessionQuery(sessionId ?? "", false);
  const primary = agent && session?.sessionKind === "primary" && session.nodeId === agent.nodeId &&
    session.boundAgentId === agent.agentId && session.id === sessionId ? session : undefined;
  const delegations = useDelegations(primary?.nodeId ?? "", primary?.id ?? "",
    [...progress.work.values()].map(entry => entry.id));
  const branches = delegations.branches;
  const items = branches.isSuccess ? branches.data.items : [];
  const waiting = items.filter(item => item.waitingSessionIds?.length);
  const completed = useMemberCompletions(primary?.id,
    branches.isSuccess && branches.isFetchedAfterMount ? branches.data : undefined);
  // Chat owns the request. Observe only fresh results while its timeline reconnects.
  const turn = useActiveTurnQuery(sessionId ?? "", false);
  const snapshot = turn.isSuccess && turn.isFetchedAfterMount ? turn.data.activeTurn : null;
  const activity = useAgentActivityStatus(sessionId, {
    activeTurn: snapshot && snapshot.identity.sessionId === sessionId &&
      !data?.data.some(item => item.identity.turnId === snapshot.identity.turnId) ? snapshot : null,
  });
  const { status, members } = teamActivity(activity, progress.work.size > 0, items);
  for (const id of completed) {
    if (!members.has(id) && id !== agent?.agentId) members.set(id, "completed");
  }
  const delegatedRequestId = data?.nextCursor && branches.isFetchedAfterMount
    ? items.filter(item => !progress.settled.has(item.requestId)).at(-1)?.requestId : undefined;
  return { ...progress, delegations, delegatedRequestId, waiting, members, status };
}

export function teamActivity(activity: AgentActivityStatus, outstanding: boolean, branches: AppProtocol.AgentDelegation[]) {
  const members = new Map<string, AgentActivityStatus>();
  for (const branch of branches) {
    const previous = members.get(branch.agentId);
    if (branch.waitingSessionIds?.length) members.set(branch.agentId, "waiting");
    else if (previous !== "waiting" && !branch.queued) members.set(branch.agentId, "working");
    else if (!previous) members.set(branch.agentId, "queued");
  }
  const busy = outstanding || members.size > 0;
  const status: AgentActivityStatus = branches.some(branch => branch.waitingSessionIds?.length) ? "waiting"
    : busy && (activity === "idle" || activity === "completed" || activity === "failed") ? "collaborating" : activity;
  return { status, members };
}
