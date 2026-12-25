import type { RowIdentityEntry, RowIdentityLedger } from "@/shared/types/ui";

export type RowMotionSource = "local_submit" | "live_event" | "history" | "replay" | "restore";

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
 * Retries reusing either ID keep the same `rowKey` and never re-trigger entry motion.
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
    entryMotionEarned: true,
    entryMotionConsumed: false,
  };
  return { ledger: indexEntry(next, entry), entry };
}

/**
 * Bind an authoritative server ACK (`messageId`, optional `turnId`) to an
 * outstanding submission (`clientMessageId` / `clientRequestId`).
 * Handles both ACK-before-event and event-before-ACK without remounts or repeated animation.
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
      entryMotionEarned: primary.entryMotionEarned || secondary.entryMotionEarned,
      entryMotionConsumed: primary.entryMotionConsumed || secondary.entryMotionConsumed,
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
    entryMotionEarned: true,
    entryMotionConsumed: false,
  };
  return { ledger: indexEntry(next, created), entry: created };
}

/**
 * Observe a committed server `messageId` from a live event, replay, restore, or history snapshot.
 * Entry motion is earned strictly when `source === "live_event"` on a previously unseen row.
 */
export function observeMessageIdentity(
  ledger: RowIdentityLedger | undefined,
  params: { messageId: string; turnId?: string; source: RowMotionSource; visible?: boolean },
): { ledger: RowIdentityLedger; entry: RowIdentityEntry } {
  const next = cloneRowLedger(ledger);
  const existingKey = next.byMessageId[params.messageId];
  const existing = existingKey ? next.byRowKey[existingKey] : undefined;
  if (existing) {
    const updated: RowIdentityEntry = {
      ...existing,
      turnId: existing.turnId ?? params.turnId,
      visible: params.visible ?? existing.visible,
      entryMotionEarned: existing.entryMotionConsumed
        ? existing.entryMotionEarned
        : existing.entryMotionEarned || params.source === "live_event",
    };
    return { ledger: indexEntry(next, updated), entry: updated };
  }
  const entry: RowIdentityEntry = {
    rowKey: defaultCommittedRowKey(params.messageId, params.turnId),
    messageId: params.messageId,
    turnId: params.turnId,
    visible: params.visible ?? (params.source === "live_event"),
    entryMotionEarned: params.source === "live_event",
    entryMotionConsumed: false,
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

export function shouldAnimateRow(ledger: RowIdentityLedger | undefined, rowKey: string): boolean {
  const entry = ledger?.byRowKey[rowKey];
  return Boolean(entry && entry.entryMotionEarned && !entry.entryMotionConsumed);
}

export function consumeRowAnimation(ledger: RowIdentityLedger | undefined, rowKey: string): RowIdentityLedger {
  const next = cloneRowLedger(ledger);
  const entry = next.byRowKey[rowKey];
  if (!entry || entry.entryMotionConsumed) return next;
  next.byRowKey[rowKey] = { ...entry, visible: true, entryMotionConsumed: true };
  return next;
}

// ---------------------------------------------------------------------------
// Scoped Session Generation Registry
// ---------------------------------------------------------------------------

const sessionGenerations = new Map<string, number>();

export function getSessionGeneration(sessionId: string): number {
  return sessionGenerations.get(sessionId) ?? 0;
}

export function bumpSessionGeneration(sessionId: string, nextGeneration?: number): number {
  const current = getSessionGeneration(sessionId);
  const next = nextGeneration !== undefined ? Math.max(current, nextGeneration) : current + 1;
  sessionGenerations.set(sessionId, next);
  return next;
}

export function resetSessionGenerationRegistry(sessionId?: string): void {
  if (sessionId === undefined) sessionGenerations.clear();
  else sessionGenerations.delete(sessionId);
}

export function readProtocolHistoryGeneration(value: unknown): number | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const gen = (value as { historyGeneration?: unknown }).historyGeneration;
  return typeof gen === "number" && Number.isFinite(gen) ? gen : undefined;
}
