import type { AppProtocol, SessionActiveTurnResponse, SessionHistoryResponse } from "@talos/sdk-browser";
import { useAppStore } from "@/shared/store/app-store";
import { clearInactiveTurnSnapshot, restoreActiveTurn } from "./stream-events";
import { bumpSessionGeneration, getSessionGeneration } from "./hooks/rowIdentityLedger";

export interface TimelineRecoveryResult {
  cursor: string | undefined;
  progressed: boolean;
}

/** A confirmed server generation change invalidates every local execution alias. */
export function observeHistoryGeneration(sessionId: string, scopeKey: string, generation: number | undefined): boolean {
  if (generation === undefined) return false;
  const store = useAppStore.getState();
  const known = store.streams[sessionId]?.serverHistoryGeneration;
  if (known !== undefined && generation <= known) return false;
  if (known === undefined) {
    store.setStreamMeta(sessionId, { serverHistoryGeneration: generation });
    return false;
  }
  clearInactiveTurnSnapshot(sessionId, "generation_reset");
  const next = getSessionGeneration(scopeKey) + 1;
  store.resetStream(sessionId, { clearIdentities: true, historyGeneration: next });
  store.setStreamMeta(sessionId, { serverHistoryGeneration: generation });
  bumpSessionGeneration(scopeKey, next);
  return true;
}

// Primary returns can have no initial user message. Prefer the Turn identity
// and fall back to the accepted message only until its Turn becomes known.
export function historySettlesTurn(history?: SessionHistoryResponse, turnId?: string, messageId?: string) {
  return history?.data.some(turn => turnId
    ? turn.identity.turnId === turnId
    : Boolean(messageId && turn.result.result.messages.some(message => message.messageId === messageId)));
}

/** Reconcile only proven coverage. Every exit validates its resume cursor. */
export function applyTimelineRecoverySnapshot(params: {
  sessionId: string;
  generationScopeKey: string;
  current: SessionActiveTurnResponse;
  history: SessionHistoryResponse;
  rejectedCursor: string | undefined;
  cursorExpired: boolean;
  expiredCursors?: ReadonlySet<string>;
}): TimelineRecoveryResult {
  const { sessionId, generationScopeKey, current, history, rejectedCursor, cursorExpired, expiredCursors } = params;
  const store = useAppStore.getState();
  if (current.historyGeneration !== undefined && history.historyGeneration !== undefined &&
      current.historyGeneration !== history.historyGeneration) {
    throw new Error("Active Turn and History belong to different generations.");
  }
  const generation = current.historyGeneration ?? history.historyGeneration;
  const knownGeneration = store.streams[sessionId]?.serverHistoryGeneration;
  if (generation !== undefined && knownGeneration !== undefined && generation < knownGeneration) {
    throw new Error("Stale Session generation.");
  }
  const reset = observeHistoryGeneration(sessionId, generationScopeKey, generation);
  const local = useAppStore.getState().streams[sessionId];
  const localSeq = local?.lastEventSeq ?? 0;
  const historyMaxSeq = history.data.at(-1)?.completedEventSeq ?? 0;
  const remote = current.activeTurn;
  const remoteCompleted = Boolean(remote && history.data.some(turn => turn.identity.turnId === remote.identity.turnId));
  const messageId = local?.activeMessageId ?? local?.pendingInput?.serverMessageId;
  const settled = historySettlesTurn(history, local?.activeTurnId, messageId);
  const matchingActive = Boolean(remote && (local?.activeTurnId
    ? local.activeTurnId === remote.identity.turnId
    : messageId ? messageId === remote.initialMessageId : !local?.pendingInput));
  const result = (cursor: string | undefined, stateAdvanced = false): TimelineRecoveryResult => {
    const invalid = (value: string | undefined) => value !== undefined &&
      (Boolean(expiredCursors?.has(value)) || (cursorExpired && value === rejectedCursor));
    if (invalid(cursor)) {
      const boundary = history.lastStableEventId ?? undefined;
      cursor = invalid(boundary) ? undefined : boundary;
    }
    const cursorAdvanced = cursor !== rejectedCursor && (cursorExpired ||
      (cursor === history.lastStableEventId && historyMaxSeq > localSeq));
    return { cursor, progressed: reset || stateAdvanced || cursorAdvanced };
  };
  const retainedCursor = () => cursorExpired ? history.lastStableEventId ?? undefined : local?.lastEventId ?? rejectedCursor;

  if (local?.isStreaming && !settled) {
    if (remote && matchingActive && !remoteCompleted && remote.lastEventSeq >= localSeq) {
      restoreActiveTurn(sessionId, remote);
      return result(remote.lastEventId, remote.lastEventSeq > localSeq);
    }
    return result(retainedCursor());
  }
  if (!reset && !settled && Math.max(historyMaxSeq, remote?.lastEventSeq ?? 0) < localSeq) {
    return result(retainedCursor());
  }
  // Idle, matching terminal, or confirmed reset: replace the live tail.
  clearInactiveTurnSnapshot(sessionId, "settled_by_history");
  store.resetLiveResponse(sessionId, { clearNotices: true });
  let nextCursor = history.lastStableEventId ?? undefined;
  store.setStreamMeta(sessionId, {
    pendingPlacementNotices: undefined, pendingAutomationInputs: undefined,
    lastEventId: nextCursor, lastEventSeq: historyMaxSeq, lastSequence: undefined,
  });
  if (remote && !remoteCompleted) {
    restoreActiveTurn(sessionId, remote);
    nextCursor = remote.lastEventId;
  }
  return result(nextCursor, Boolean(local?.isStreaming && settled) || Boolean(remote && !remoteCompleted && remote.lastEventSeq > localSeq));
}

/** Losing the subscription does not terminate the Turn. */
export function timelineDisconnected(sessionId: string, error: AppProtocol.ApiError) {
  const state = useAppStore.getState();
  const current = state.streams[sessionId];
  if (!current?.isStreaming) {
    if (!current?.error) state.setStreamError(sessionId, error);
    return;
  }
  const failures = (current.reconnectAttempt ?? 0) + 1;
  state.setStreamMeta(sessionId, {
    error,
    reconnectAttempt: failures,
    showReconnectControls: failures >= 4,
    connectionState: current.connectionState === "cancelling" ? "cancelling" : "detached",
  });
}

export function timelineRecovered(sessionId: string) {
  const state = useAppStore.getState();
  const current = state.streams[sessionId];
  if (!current?.isStreaming || !current.reconnectAttempt) return;
  state.setStreamMeta(sessionId, {
    error: undefined,
    reconnectAttempt: undefined,
    showReconnectControls: false,
    connectionState: current.connectionState === "cancelling" ? "cancelling" : "streaming",
  });
}
