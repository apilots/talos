import { useDelegations } from "./useDelegations";
import { usePendingInterrupts, currentSessionTurn, deriveSessionExecution, primaryProgress, useConnectionKey, type SessionExecutionState } from "@/features/chat";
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

// Terminal reactions are transient. Loading history must never replay them.
function avatarActivity(phase: SessionExecutionState["phase"] | "collaborating", outcome?: StreamSessionState["lastOutcome"]): AgentActivityStatus {
  if (phase === "cancelling") return "paused";
  return phase === "idle" && outcome ? outcome.status === "stopped" ? "idle" : outcome.status : phase;
}

const celebrationMs = 2600;

// Ignore events already present when a conversation is selected, and stale reconnect replay.
function useLiveOutcome(sessionId: string | null | undefined, outcome: StreamSessionState["lastOutcome"]) {
  const last = useRef({ sessionId, outcome });
  const [shown, setShown] = useState<StreamSessionState["lastOutcome"]>();
  useEffect(() => {
    const previous = last.current;
    last.current = { sessionId, outcome };
    if (!outcome || outcome.status === "stopped" || previous.sessionId !== sessionId) {
      setShown(undefined);
      return;
    }
    if (outcome === previous.outcome) return;
    if (Date.now() - outcome.occurredAt * 1000 > 10_000) return;
    setShown(outcome);
    const timer = window.setTimeout(() => setShown(undefined), outcome.status === "failed" ? 6000 : celebrationMs);
    return () => window.clearTimeout(timer);
  }, [sessionId, outcome]);
  return shown === outcome ? shown : undefined;
}

export function useAgentActivityStatus(sessionId?: string | null): AgentActivityStatus {
  const stream = useAppStore(state => sessionId ? state.streams[sessionId] : undefined);
  const outcome = useLiveOutcome(sessionId, stream?.lastOutcome);
  return avatarActivity(deriveSessionExecution({ stream }).phase, outcome);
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
  const snapshot = branches.isSuccess && branches.isFetchedAfterMount ? branches.data : undefined;
  const items = snapshot?.items.filter(item => !progress.settled.has(item.requestId)) ?? [];
  const waiting = items.filter(item => item.waitingSessionIds?.length);
  const completed = useMemberCompletions(primary?.id, snapshot);
  // Chat owns the request. Observe only fresh results while its timeline reconnects.
  const turn = useActiveTurnQuery(sessionId ?? "", false);
  const stream = useAppStore(state => sessionId ? state.streams[sessionId] : undefined);
  const outcome = useLiveOutcome(sessionId, stream?.lastOutcome);
  const interrupts = usePendingInterrupts(useConnectionKey(), sessionId ?? "");
  const activeTurn = sessionId && turn.isSuccess && turn.isFetchedAfterMount
    ? currentSessionTurn(sessionId, stream, data, turn.data.activeTurn) : undefined;
  // Live branches can outlast the history page containing their handoff.
  const requests = new Map<string, AppProtocol.AgentDelegation[]>();
  for (const id of progress.work.keys()) requests.set(id, []);
  for (const item of items) {
    const branches = requests.get(item.requestId);
    if (branches) branches.push(item);
    else requests.set(item.requestId, [item]);
  }
  const execution = deriveSessionExecution({
    stream, activeTurn, interrupts,
    background: { requests, waiting: waiting.length > 0 },
  });
  const phase = execution.phase === "idle" ? execution.background ?? "idle" : execution.phase;
  const status = avatarActivity(phase, outcome);
  const members = memberActivity(items);
  for (const id of completed) {
    if (!members.has(id) && id !== agent?.agentId) members.set(id, "completed");
  }
  return { ...progress, requests, delegations, waiting, members, status, execution };
}

export function memberActivity(branches: AppProtocol.AgentDelegation[]) {
  const members = new Map<string, AgentActivityStatus>();
  for (const branch of branches) {
    const previous = members.get(branch.agentId);
    if (branch.waitingSessionIds?.length) members.set(branch.agentId, "waiting");
    else if (previous !== "waiting" && !branch.queued) members.set(branch.agentId, "working");
    else if (!previous) members.set(branch.agentId, "queued");
  }
  return members;
}
