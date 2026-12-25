import { useSyncExternalStore } from "react";
import type { ActiveTurnSnapshot } from "@talos/sdk-core";
import type { RowIdentityEntry, RowIdentityLedger } from "@/shared/types/ui";

// ---------------------------------------------------------------------------
// Unified Row Identity Alias Table (clientMessageId <-> clientRequestId <-> messageId)
// ---------------------------------------------------------------------------

export function createRowIdentityLedger(): RowIdentityLedger {
  return { byRowKey: {}, byClientMessageId: {}, byClientRequestId: {}, byMessageId: {} };
}

function cloneRowLedger(ledger: RowIdentityLedger | undefined): RowIdentityLedger {
  if (!ledger) return createRowIdentityLedger();
  return {
    byRowKey: { ...ledger.byRowKey },
    byClientMessageId: { ...ledger.byClientMessageId },
    byClientRequestId: { ...ledger.byClientRequestId },
    byMessageId: { ...ledger.byMessageId },
  };
}

function indexEntry(ledger: RowIdentityLedger, entry: RowIdentityEntry): RowIdentityLedger {
  ledger.byRowKey[entry.rowKey] = entry;
  if (entry.clientMessageId) ledger.byClientMessageId[entry.clientMessageId] = entry.rowKey;
  if (entry.clientRequestId) ledger.byClientRequestId[entry.clientRequestId] = entry.rowKey;
  if (entry.messageId) ledger.byMessageId[entry.messageId] = entry.rowKey;
  return ledger;
}

function defaultCommittedRowKey(messageId: string, turnId?: string): string {
  return turnId ? `user-${turnId}-${messageId}` : `user-${messageId}`;
}

/**
 * Register a locally submitted user row with its stable `clientMessageId` and
 * submission idempotency key `clientRequestId`.
 * Retries reusing either ID keep the same `rowKey`.
 */
export function registerLocalSubmission(
  ledger: RowIdentityLedger | undefined,
  params: { clientMessageId: string; clientRequestId: string; visible?: boolean },
): { ledger: RowIdentityLedger; entry: RowIdentityEntry } {
  const next = cloneRowLedger(ledger);
  const existingKey = next.byClientMessageId[params.clientMessageId] ?? next.byClientRequestId[params.clientRequestId];
  const existing = existingKey ? next.byRowKey[existingKey] : undefined;
  if (existing) {
    const updated: RowIdentityEntry = {
      ...existing,
      clientMessageId: existing.clientMessageId ?? params.clientMessageId,
      clientRequestId: params.clientRequestId,
      visible: params.visible ?? existing.visible,
    };
    return { ledger: indexEntry(next, updated), entry: updated };
  }
  const entry: RowIdentityEntry = {
    rowKey: params.clientMessageId,
    clientMessageId: params.clientMessageId,
    clientRequestId: params.clientRequestId,
    visible: params.visible ?? false,
  };
  return { ledger: indexEntry(next, entry), entry };
}

/**
 * Bind an authoritative server ACK (`messageId`, optional `turnId`) to an
 * outstanding submission (`clientMessageId` / `clientRequestId`).
 * Handles both ACK-before-event and event-before-ACK without remounts.
 */
export function bindSubmissionAck(
  ledger: RowIdentityLedger | undefined,
  params: {
    clientMessageId: string;
    clientRequestId?: string;
    messageId?: string | null;
    turnId?: string;
    visible?: boolean;
  },
): { ledger: RowIdentityLedger; entry: RowIdentityEntry | undefined } {
  const next = cloneRowLedger(ledger);
  const submissionKey =
    (params.clientRequestId ? next.byClientRequestId[params.clientRequestId] : undefined) ??
    next.byClientMessageId[params.clientMessageId];
  const submission = submissionKey ? next.byRowKey[submissionKey] : undefined;
  if (!params.messageId) return { ledger: next, entry: submission };

  const messageKey = next.byMessageId[params.messageId];
  const messageEntry = messageKey ? next.byRowKey[messageKey] : undefined;
  if (submission && messageEntry && submission.rowKey !== messageEntry.rowKey) {
    // Event-before-ACK: preserve whichever rowKey became visible first.
    const primary = messageEntry.visible && !submission.visible ? messageEntry : submission;
    const secondary = primary === messageEntry ? submission : messageEntry;
    const merged: RowIdentityEntry = {
      rowKey: primary.rowKey,
      clientMessageId: primary.clientMessageId ?? secondary.clientMessageId ?? params.clientMessageId,
      clientRequestId: primary.clientRequestId ?? secondary.clientRequestId ?? params.clientRequestId,
      messageId: params.messageId,
      turnId: primary.turnId ?? secondary.turnId ?? params.turnId,
      visible: primary.visible || secondary.visible || (params.visible ?? false),
    };
    delete next.byRowKey[secondary.rowKey];
    for (const map of [next.byClientMessageId, next.byClientRequestId, next.byMessageId]) {
      for (const [k, v] of Object.entries(map)) {
        if (v === secondary.rowKey) map[k] = merged.rowKey;
      }
    }
    return { ledger: indexEntry(next, merged), entry: merged };
  }

  const base = submission ?? messageEntry;
  if (base) {
    const updated: RowIdentityEntry = {
      ...base,
      clientMessageId: base.clientMessageId ?? params.clientMessageId,
      clientRequestId: base.clientRequestId ?? params.clientRequestId,
      messageId: params.messageId,
      turnId: params.turnId ?? base.turnId,
      visible: params.visible ?? base.visible,
    };
    return { ledger: indexEntry(next, updated), entry: updated };
  }

  const created: RowIdentityEntry = {
    rowKey: params.clientMessageId,
    clientMessageId: params.clientMessageId,
    clientRequestId: params.clientRequestId,
    messageId: params.messageId,
    turnId: params.turnId,
    visible: params.visible ?? true,
  };
  return { ledger: indexEntry(next, created), entry: created };
}

/** Observe a committed server `messageId` from a live event, replay, restore, or history snapshot. */
export function observeMessageIdentity(
  ledger: RowIdentityLedger | undefined,
  params: { messageId: string; turnId?: string; visible?: boolean },
): { ledger: RowIdentityLedger; entry: RowIdentityEntry } {
  const next = cloneRowLedger(ledger);
  const existingKey = next.byMessageId[params.messageId];
  const existing = existingKey ? next.byRowKey[existingKey] : undefined;
  if (existing) {
    const updated: RowIdentityEntry = {
      ...existing,
      turnId: existing.turnId ?? params.turnId,
      visible: params.visible ?? existing.visible,
    };
    return { ledger: indexEntry(next, updated), entry: updated };
  }
  const entry: RowIdentityEntry = {
    rowKey: defaultCommittedRowKey(params.messageId, params.turnId),
    messageId: params.messageId,
    turnId: params.turnId,
    visible: params.visible ?? false,
  };
  return { ledger: indexEntry(next, entry), entry };
}

export function resolveRowKey(
  ledger: RowIdentityLedger | undefined,
  lookup: { clientMessageId?: string; clientRequestId?: string; messageId?: string; fallbackId: string },
): string {
  if (!ledger) return lookup.fallbackId;
  if (lookup.messageId && ledger.byMessageId[lookup.messageId]) return ledger.byMessageId[lookup.messageId];
  if (lookup.clientMessageId && ledger.byClientMessageId[lookup.clientMessageId]) return ledger.byClientMessageId[lookup.clientMessageId];
  if (lookup.clientRequestId && ledger.byClientRequestId[lookup.clientRequestId]) return ledger.byClientRequestId[lookup.clientRequestId];
  return lookup.fallbackId;
}

// ---------------------------------------------------------------------------
// Protocol-Anchored Generation & Snapshot Guards
// ---------------------------------------------------------------------------

export type StreamEventSource = "live" | "replay" | "resync";

export interface CompletionSideEffect {
  kind: "turn_completed" | "turn_failed";
  sessionId: string;
  turnId: string;
  eventSeq: number;
  eventId: string;
  historyGeneration: number;
}

export function canRestoreActiveTurnSnapshot(
  current: { historyGeneration?: number; lastEventSeq?: number; activeTurnId?: string } | undefined,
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

// ---------------------------------------------------------------------------
// Scoped Session Generation Registry (keyed by connection + computer + session)
// ---------------------------------------------------------------------------

const sessionGenerations = new Map<string, number>();
const generationListeners = new Map<string, Set<() => void>>();

export function sessionGenerationScopeKey(
  connectionKey: string,
  sessionId: string,
  computerId?: string,
): string {
  return JSON.stringify([connectionKey, computerId ?? null, sessionId]);
}

export function getSessionGeneration(scopeKey: string): number {
  return sessionGenerations.get(scopeKey) ?? 0;
}

export function bumpSessionGeneration(scopeKey: string, nextGeneration?: number): number {
  const current = getSessionGeneration(scopeKey);
  const next = nextGeneration !== undefined ? Math.max(current, nextGeneration) : current + 1;
  if (next === current) return current;
  sessionGenerations.set(scopeKey, next);
  for (const listener of generationListeners.get(scopeKey) ?? []) {
    listener();
  }
  return next;
}

export function useSessionGeneration(scopeKey: string): number {
  return useSyncExternalStore(
    (onStoreChange) => {
      let listeners = generationListeners.get(scopeKey);
      if (!listeners) {
        listeners = new Set();
        generationListeners.set(scopeKey, listeners);
      }
      listeners.add(onStoreChange);
      return () => {
        listeners.delete(onStoreChange);
        if (listeners.size === 0) generationListeners.delete(scopeKey);
      };
    },
    () => getSessionGeneration(scopeKey),
    () => getSessionGeneration(scopeKey),
  );
}

export function resetSessionGenerationRegistry(scopeKey?: string): void {
  if (scopeKey === undefined) {
    sessionGenerations.clear();
    for (const listeners of generationListeners.values()) {
      for (const listener of listeners) listener();
    }
  } else {
    sessionGenerations.delete(scopeKey);
    for (const listener of generationListeners.get(scopeKey) ?? []) listener();
  }
}

export function readProtocolHistoryGeneration(value: unknown): number | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const gen = (value as { historyGeneration?: unknown }).historyGeneration;
  return typeof gen === "number" && Number.isFinite(gen) ? gen : undefined;
}
