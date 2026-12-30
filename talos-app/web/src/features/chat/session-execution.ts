import type { ActiveTurnSnapshot, SessionHistoryResponse } from "@talos/sdk-core";
import type { StreamSessionState } from "@/shared/types/ui";
import { canRestoreActiveTurnSnapshot } from "./hooks/rowIdentityLedger";
import { activeContextCompaction } from "./timeline-state";

export type SessionStopTarget = { type: "turn" | "request"; id: string };

export interface SessionExecutionState {
  phase: "idle" | "thinking" | "working" | "waiting" | "retrying" | "cancelling";
  activeTurnId?: string;
  background?: "collaborating" | "waiting" | "cancelling";
  canStart: boolean;
  canSteer: boolean;
}

// A polling response may trail the live timeline or refer to a completed Turn.
export function currentSessionTurn(
  sessionId: string, stream: StreamSessionState | undefined, history: SessionHistoryResponse | undefined,
  snapshot?: ActiveTurnSnapshot | null,
) {
  if (!snapshot || snapshot.identity.sessionId !== sessionId) return;
  const id = snapshot.identity.turnId;
  if (stream?.isStreaming && stream.activeTurnId !== id) return;
  if (history?.data.some(turn => turn.identity.turnId === id)) return;
  // A failed stop can detach a still-live turn without advancing its sequence.
  const decision = canRestoreActiveTurnSnapshot(stream, snapshot);
  if (decision === "ignore" || (decision === "metadata_only" && stream?.isStreaming)) return;
  return snapshot;
}

// A Primary can admit another user message while a request awaits its peers.
// Only a real Turn can be steered. A branch ID is never a stop target here.
export function deriveSessionExecution({
  stream, activeTurn, background, interrupts,
}: {
  stream?: StreamSessionState;
  activeTurn?: ActiveTurnSnapshot;
  background?: { requests: ReadonlyMap<string, unknown>; waiting: boolean };
  interrupts?: SessionStopTarget[];
}): SessionExecutionState {
  const local = stream?.isStreaming || stream?.connectionState === "awaiting";
  const activeTurnId = local ? stream?.activeTurnId : activeTurn?.identity.turnId;
  const stopping = interrupts?.some(stop => stop.type === "turn" && stop.id === activeTurnId) ||
    stream?.connectionState === "cancelling" ||
    activeTurn?.state === "cancelling" || activeTurn?.cancellationRequested;
  const resuming = stream?.pendingUserAction?.state === "resuming";
  const waiting = !resuming && (stream?.pendingUserAction?.state === "pending" ||
    activeTurn?.state === "waitingForInput" || activeTurn?.pendingInput?.type === "userAction");
  const compacting = Boolean(activeContextCompaction(stream));

  let phase: SessionExecutionState["phase"] = "idle";
  if (stopping) phase = "cancelling";
  else if (waiting) phase = "waiting";
  else if (local && (stream?.connectionState === "reconnecting" || stream?.connectionState === "awaiting" && stream.retryOfMessageId)) phase = "retrying";
  else if (local || activeTurnId || resuming) phase = stream?.blocks.some(block =>
    block.kind === "tool" ? block.status === "running" : block.kind === "timeline" &&
      block.items.some(item => item.kind === "tool_call" && (item.status === "running" || item.status === "queued")),
  ) ? "working" : "thinking";

  const stoppingRequest = interrupts?.some(stop => stop.type === "request" && background?.requests.has(stop.id));
  return {
    phase, activeTurnId,
    background: background?.waiting ? "waiting" : stoppingRequest ? "cancelling"
      : background?.requests.size ? "collaborating" : undefined,
    // A submitted user action stays locked while the server resumes its Turn.
    canStart: !compacting && phase === "idle",
    canSteer: !compacting && !stopping && !waiting && !resuming,
  };
}
