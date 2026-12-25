import type {
  AgentMessage,
  SessionHistoryResponse,
  SessionHistoryTurn,
  TimelineEvent,
} from "@talos/sdk-core";
import type { RowIdentityLedger } from "@/shared/types/ui";
import {
  createRowIdentityLedger,
  observeMessageIdentity,
  type RowMotionSource,
} from "./rowIdentityLedger";

export {
  bindSubmissionAck,
  bumpSessionGeneration,
  consumeRowAnimation,
  createRowIdentityLedger,
  getSessionGeneration,
  observeMessageIdentity,
  readProtocolHistoryGeneration,
  registerLocalSubmission,
  resetSessionGenerationRegistry,
  resolveRowKey,
  shouldAnimateRow,
} from "./rowIdentityLedger";

export {
  canRestoreActiveTurnSnapshot,
  reconcileActiveTurnSnapshot,
  reconcileTimelineEvent,
  type CompletionSideEffect,
  type StreamEventSource,
} from "./sessionEventReconciler";

export interface HistorySnapshotEnvelope {
  response: SessionHistoryResponse;
  historyGeneration?: number;
  coveredThroughEventSeq?: number;
  reset?: boolean;
  deletedTurnIds?: readonly string[];
  paginated?: boolean;
}

export interface TurnMetadataPatch {
  turnId: string;
  historyGeneration?: number;
  automationInput?: SessionHistoryTurn["automationInput"];
  notice?: TimelineEvent;
}

interface LedgerActiveTurnState {
  turnId: string;
  lastEventSeq: number;
  lastEventId: string;
  isStreaming: boolean;
  cancellationRequested: boolean;
}

export interface SessionStreamingLedgerState {
  scopeKey: string;
  historyGeneration: number;
  history: SessionHistoryResponse | undefined;
  historyCoveredThroughEventSeq: number;
  lastEventSeq: number;
  lastEventId: string | undefined;
  activeTurn: LedgerActiveTurnState | undefined;
  localCompletedTurnIds: ReadonlySet<string>;
  deletedTurnIds: ReadonlySet<string>;
  rowIdentities: RowIdentityLedger;
}

export function createSessionStreamingLedger(scopeKey: string, initialGeneration = 0): SessionStreamingLedgerState {
  return {
    scopeKey,
    historyGeneration: initialGeneration,
    history: undefined,
    historyCoveredThroughEventSeq: 0,
    lastEventSeq: 0,
    lastEventId: undefined,
    activeTurn: undefined,
    localCompletedTurnIds: new Set(),
    deletedTurnIds: new Set(),
    rowIdentities: createRowIdentityLedger(),
  };
}

/** Advance `historyGeneration` and invalidate the previous scope silently. */
export function advanceGeneration(
  state: SessionStreamingLedgerState,
  nextGeneration?: number,
): { state: SessionStreamingLedgerState; changed: boolean } {
  const target = nextGeneration ?? state.historyGeneration + 1;
  if (target <= state.historyGeneration) return { state, changed: false };
  return {
    changed: true,
    state: {
      ...createSessionStreamingLedger(state.scopeKey, target),
      history: { data: [], nextCursor: null, lastStableEventId: null },
    },
  };
}

function sortTurns(turns: SessionHistoryTurn[]): SessionHistoryTurn[] {
  return [...turns].sort((left, right) => left.completedEventSeq - right.completedEventSeq);
}

function mergeTurn(existing: SessionHistoryTurn, incoming: SessionHistoryTurn): SessionHistoryTurn {
  const notices = new Map([...existing.notices, ...incoming.notices].map((n) => [n.eventId, n]));
  const preceding = new Map([...existing.precedingNotices, ...incoming.precedingNotices].map((n) => [n.eventId, n]));
  const preferred = incoming.completedEventSeq >= existing.completedEventSeq ? incoming : existing;
  return {
    ...preferred,
    automationInput: incoming.automationInput ?? existing.automationInput ?? null,
    notices: [...notices.values()].sort((a, b) => a.eventSeq - b.eventSeq),
    precedingNotices: [...preceding.values()].sort((a, b) => a.eventSeq - b.eventSeq),
  };
}

export function observeMessagesInLedger(
  ledger: RowIdentityLedger,
  messages: readonly AgentMessage[],
  turnId: string,
  source: RowMotionSource,
): RowIdentityLedger {
  let next = ledger;
  for (const message of messages) {
    if (message.role === "user") {
      next = observeMessageIdentity(next, { messageId: message.messageId, turnId, source }).ledger;
    }
  }
  return next;
}

/** Protocol-anchored History snapshot reconciliation (merge-only unless explicit reset/tombstones). */
export function reconcileHistorySnapshot(
  state: SessionStreamingLedgerState,
  envelope: HistorySnapshotEnvelope,
) {
  let current = state;
  let generationChanged = false;
  if (envelope.historyGeneration !== undefined) {
    if (envelope.historyGeneration < current.historyGeneration) {
      return { state: current, applied: false, generationChanged: false, reason: "stale_generation" as const };
    }
    if (envelope.historyGeneration > current.historyGeneration) {
      current = advanceGeneration(current, envelope.historyGeneration).state;
      generationChanged = true;
    }
  }

  const deletedTurnIds = new Set(current.deletedTurnIds);
  for (const id of envelope.deletedTurnIds ?? []) deletedTurnIds.add(id);

  const incomingTurns = sortTurns(envelope.response.data).filter((t) => !deletedTurnIds.has(t.identity.turnId));
  const incomingMaxSeq = envelope.coveredThroughEventSeq ?? (incomingTurns.at(-1)?.completedEventSeq ?? 0);

  let rowIdentities = current.rowIdentities;
  for (const turn of incomingTurns) {
    rowIdentities = observeMessagesInLedger(rowIdentities, turn.result.result.messages, turn.identity.turnId, "history");
  }

  if (envelope.reset) {
    const nextCovered = Math.max(incomingMaxSeq, incomingTurns.at(-1)?.completedEventSeq ?? 0);
    return {
      applied: true,
      generationChanged,
      reason: generationChanged ? ("generation_advanced" as const) : ("applied_reset" as const),
      state: {
        ...current,
        history: { data: incomingTurns, nextCursor: envelope.response.nextCursor, lastStableEventId: envelope.response.lastStableEventId },
        historyCoveredThroughEventSeq: nextCovered,
        lastEventSeq: Math.max(current.lastEventSeq, nextCovered),
        lastEventId: envelope.response.lastStableEventId ?? current.lastEventId,
        activeTurn: undefined,
        localCompletedTurnIds: new Set<string>(),
        deletedTurnIds,
        rowIdentities,
      },
    };
  }

  const existingTurns = (current.history?.data ?? []).filter((t) => !deletedTurnIds.has(t.identity.turnId));
  const byTurnId = new Map<string, SessionHistoryTurn>(existingTurns.map((t) => [t.identity.turnId, t]));
  for (const turn of incomingTurns) {
    const existing = byTurnId.get(turn.identity.turnId);
    byTurnId.set(turn.identity.turnId, existing ? mergeTurn(existing, turn) : turn);
  }
  const mergedTurns = sortTurns([...byTurnId.values()]);
  const existingMinSeq = existingTurns[0]?.completedEventSeq;
  const incomingMinSeq = incomingTurns[0]?.completedEventSeq;
  const existingMaxSeq = existingTurns.at(-1)?.completedEventSeq ?? 0;

  const nextCursor = !existingTurns.length
    ? envelope.response.nextCursor
    : !incomingTurns.length
      ? (current.history?.nextCursor ?? envelope.response.nextCursor)
      : (incomingMinSeq !== undefined && existingMinSeq !== undefined && incomingMinSeq <= existingMinSeq)
        ? envelope.response.nextCursor
        : (current.history?.nextCursor ?? null);

  const lastStableEventId =
    incomingMaxSeq >= existingMaxSeq && envelope.response.lastStableEventId
      ? envelope.response.lastStableEventId
      : (current.history?.lastStableEventId ?? envelope.response.lastStableEventId);

  const nextCovered = Math.max(current.historyCoveredThroughEventSeq, incomingMaxSeq, mergedTurns.at(-1)?.completedEventSeq ?? 0);
  const activeTurnSettled = Boolean(current.activeTurn && byTurnId.has(current.activeTurn.turnId));
  const nextLocalCompleted = new Set(current.localCompletedTurnIds);
  for (const turn of incomingTurns) nextLocalCompleted.delete(turn.identity.turnId);

  return {
    applied: true,
    generationChanged,
    reason: generationChanged ? ("generation_advanced" as const) : ("merged" as const),
    state: {
      ...current,
      history: { data: mergedTurns, nextCursor, lastStableEventId },
      historyCoveredThroughEventSeq: nextCovered,
      lastEventSeq: Math.max(current.lastEventSeq, nextCovered),
      lastEventId: nextCovered > current.lastEventSeq && lastStableEventId ? lastStableEventId : current.lastEventId,
      activeTurn: activeTurnSettled ? undefined : current.activeTurn,
      localCompletedTurnIds: nextLocalCompleted,
      deletedTurnIds,
      rowIdentities,
    },
  };
}

/** Patch metadata on a Turn without ever replacing message/block arrays. */
export function patchHistoryMetadata(
  state: SessionStreamingLedgerState,
  patch: TurnMetadataPatch,
): { state: SessionStreamingLedgerState; applied: boolean } {
  if ((patch.historyGeneration !== undefined && patch.historyGeneration < state.historyGeneration) || !state.history) {
    return { state, applied: false };
  }
  let changed = false;
  const nextData = state.history.data.map((turn) => {
    if (turn.identity.turnId !== patch.turnId) return turn;
    let updated = turn;
    if (patch.automationInput !== undefined && patch.automationInput !== turn.automationInput) {
      updated = { ...updated, automationInput: patch.automationInput };
      changed = true;
    }
    if (patch.notice && patch.notice.event.type === "systemNotice") {
      const field = patch.notice.event.data.notice.content.type === "gitPlacement" ? "precedingNotices" : "notices";
      if (!updated[field].some((entry) => entry.eventId === patch.notice!.eventId)) {
        updated = { ...updated, [field]: [...updated[field], patch.notice].sort((a, b) => a.eventSeq - b.eventSeq) };
        changed = true;
      }
    }
    return updated;
  });
  return changed ? { applied: true, state: { ...state, history: { ...state.history, data: nextData } } } : { state, applied: false };
}
