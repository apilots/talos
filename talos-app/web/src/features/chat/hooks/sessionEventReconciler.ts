import type { ActiveTurnSnapshot, SessionActiveTurnResponse, TimelineEvent } from "@talos/sdk-core";
import { observeMessageIdentity } from "./rowIdentityLedger";
import {
  advanceGeneration,
  observeMessagesInLedger,
  type SessionStreamingLedgerState,
} from "./sessionStreamingLedger";

export type StreamEventSource = "live" | "replay" | "resync";

export interface ActiveTurnSnapshotEnvelope {
  response: SessionActiveTurnResponse;
  historyGeneration?: number;
}

export interface TimelineEventEnvelope {
  event: TimelineEvent;
  historyGeneration?: number;
  source?: StreamEventSource;
}

export interface CompletionSideEffect {
  kind: "turn_completed" | "turn_failed";
  sessionId: string;
  turnId: string;
  eventSeq: number;
  eventId: string;
  historyGeneration: number;
}

/** Reconcile an ActiveTurnSnapshot read without wiping active streaming blocks on stale/empty reads. */
export function reconcileActiveTurnSnapshot(
  state: SessionStreamingLedgerState,
  envelope: ActiveTurnSnapshotEnvelope,
) {
  let current = state;
  if (envelope.historyGeneration !== undefined) {
    if (envelope.historyGeneration < current.historyGeneration) {
      return { state: current, applied: false, action: "ignore" as const, reason: "stale_generation" as const };
    }
    if (envelope.historyGeneration > current.historyGeneration) {
      current = advanceGeneration(current, envelope.historyGeneration).state;
    }
  }
  const { activeTurn, lastCompletedEventSeq } = envelope.response;
  if (!activeTurn) {
    if (current.activeTurn?.isStreaming) {
      return { state: current, applied: false, action: "ignore" as const, reason: "empty_active_turn_during_streaming" as const };
    }
    if (lastCompletedEventSeq > current.historyCoveredThroughEventSeq) {
      return { state: current, applied: false, action: "needs_history_reload" as const, reason: "needs_history_reload" as const };
    }
    return { state: { ...current, activeTurn: undefined }, applied: true, action: "settle_idle" as const, reason: "settled_idle" as const };
  }
  if (lastCompletedEventSeq > current.historyCoveredThroughEventSeq) {
    return { state: current, applied: false, action: "needs_history_reload" as const, reason: "needs_history_reload" as const };
  }
  if (current.history?.data.some((t) => t.identity.turnId === activeTurn.identity.turnId)) {
    return { state: current, applied: false, action: "ignore" as const, reason: "already_completed_in_history" as const };
  }
  if (activeTurn.lastEventSeq < current.lastEventSeq) {
    return { state: current, applied: false, action: "ignore" as const, reason: "stale_event_seq" as const };
  }
  if (current.activeTurn?.turnId === activeTurn.identity.turnId && activeTurn.lastEventSeq === current.lastEventSeq) {
    return {
      state: { ...current, activeTurn: { ...current.activeTurn, cancellationRequested: activeTurn.cancellationRequested } },
      applied: true,
      action: "metadata_only" as const,
      reason: "same_event_seq" as const,
    };
  }
  const rowIdentities = observeMessagesInLedger(current.rowIdentities, activeTurn.messages, activeTurn.identity.turnId, "restore");
  return {
    applied: true,
    action: "restore" as const,
    reason: "restored" as const,
    state: {
      ...current,
      lastEventSeq: Math.max(current.lastEventSeq, activeTurn.lastEventSeq),
      lastEventId: activeTurn.lastEventId,
      activeTurn: {
        turnId: activeTurn.identity.turnId,
        lastEventSeq: activeTurn.lastEventSeq,
        lastEventId: activeTurn.lastEventId,
        isStreaming: true,
        cancellationRequested: activeTurn.cancellationRequested,
      },
      rowIdentities,
    },
  };
}

/** Reconcile a Timeline event; emits `completionEffect` ONLY for live completions (replays/resyncs stay silent). */
export function reconcileTimelineEvent(
  state: SessionStreamingLedgerState,
  envelope: TimelineEventEnvelope,
) {
  let current = state;
  if (envelope.historyGeneration !== undefined) {
    if (envelope.historyGeneration < current.historyGeneration) {
      return { state: current, accepted: false, reason: "stale_generation" as const, completionEffect: undefined };
    }
    if (envelope.historyGeneration > current.historyGeneration) {
      current = advanceGeneration(current, envelope.historyGeneration).state;
    }
  }
  const { event } = envelope;
  const source: StreamEventSource = envelope.source ?? "live";
  if (event.eventSeq <= current.lastEventSeq) {
    return { state: current, accepted: false, reason: "stale_or_duplicate_seq" as const, completionEffect: undefined };
  }
  let rowIdentities = current.rowIdentities;
  let activeTurn = current.activeTurn;
  let localCompletedTurnIds = current.localCompletedTurnIds;
  let completionEffect: CompletionSideEffect | undefined;
  if (event.event.type === "agent") {
    const { identity, payload } = event.event.data;
    if (payload.type === "messageStarted" && payload.data.message.role === "user") {
      rowIdentities = observeMessageIdentity(rowIdentities, {
        messageId: payload.data.message.messageId,
        turnId: identity.turnId,
        source: source === "live" ? "live_event" : "replay",
        visible: true,
      }).ledger;
    }
    if (payload.type === "turnCompleted" || payload.type === "turnFailed") {
      activeTurn = undefined;
      const nextCompleted = new Set(current.localCompletedTurnIds);
      nextCompleted.add(identity.turnId);
      localCompletedTurnIds = nextCompleted;
      if (source === "live") {
        completionEffect = {
          kind: payload.type === "turnCompleted" ? "turn_completed" : "turn_failed",
          sessionId: identity.sessionId,
          turnId: identity.turnId,
          eventSeq: event.eventSeq,
          eventId: event.eventId,
          historyGeneration: current.historyGeneration,
        };
      }
    } else {
      activeTurn = {
        turnId: identity.turnId,
        lastEventSeq: event.eventSeq,
        lastEventId: event.eventId,
        isStreaming: true,
        cancellationRequested: activeTurn?.turnId === identity.turnId ? activeTurn.cancellationRequested : false,
      };
    }
  }
  return {
    accepted: true,
    reason: "applied" as const,
    completionEffect,
    state: { ...current, lastEventSeq: event.eventSeq, lastEventId: event.eventId, activeTurn, localCompletedTurnIds, rowIdentities },
  };
}

export function canRestoreActiveTurnSnapshot(
  current: { historyGeneration?: number; lastEventSeq?: number; activeTurnId?: string; isStreaming?: boolean } | undefined,
  snapshot: ActiveTurnSnapshot,
  snapshotGeneration?: number,
): "ignore" | "metadata_only" | "restore" {
  const currentGen = current?.historyGeneration ?? 0;
  if (snapshotGeneration !== undefined && snapshotGeneration < currentGen) return "ignore";
  if (snapshotGeneration !== undefined && snapshotGeneration > currentGen) return "restore";
  const currentSeq = current?.lastEventSeq ?? -1;
  if (currentSeq > snapshot.lastEventSeq) return "ignore";
  if (currentSeq === snapshot.lastEventSeq && current?.activeTurnId === snapshot.identity.turnId) return "metadata_only";
  return "restore";
}
