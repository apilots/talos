import type { SessionHistoryResponse } from "@talos/sdk-browser";
import { primaryProgress } from "./primary-progress";
import { getSessionHistory } from "./api";
import { getSessionGeneration, sessionGenerationScopeKey } from "./hooks/rowIdentityLedger";

const EMPTY_HISTORY: SessionHistoryResponse = { data: [], nextCursor: null, lastStableEventId: null };

type CachedHistory = SessionHistoryResponse & { refreshThrough?: number };

// Cancelling the last live branch can either stop its handoff in place or
// leave it open for a final reply. Only the server can distinguish the two.
export function recheckHandoff(history: CachedHistory | undefined, requestId: string) {
  const id = primaryProgress(history).work.get(requestId)?.id;
  if (!id || !history) return history;
  const turn = history.data.find(entry => entry.notices.some(notice => notice.eventId === id));
  if (!turn) return history;
  return { ...history, refreshThrough: Math.min(history.refreshThrough ?? Infinity, turn.completedEventSeq) };
}

/** Preserve loaded Turns while refreshing newly completed or explicitly invalidated history. */
export async function refreshSessionHistory(
  sessionId: string,
  computerId: string | undefined,
  cached: () => CachedHistory | undefined,
  connectionKey = "",
) {
  const scopeKey = sessionGenerationScopeKey(connectionKey, sessionId, computerId);
  const startGeneration = getSessionGeneration(scopeKey);
  const previous = cached();
  const previousTail = previous?.data.at(-1)?.completedEventSeq ?? 0;

  const firstPage = chronological(await getSessionHistory(sessionId, computerId, null, true));
  const stale = () => getSessionGeneration(scopeKey) !== startGeneration;
  if (stale()) return cached() ?? EMPTY_HISTORY;
  const retainedAtRead = cached();
  const compareGeneration = (retained: SessionHistoryResponse | undefined, page: SessionHistoryResponse) =>
    retained?.historyGeneration !== undefined && page.historyGeneration !== undefined
      ? page.historyGeneration - retained.historyGeneration : 0;
  const change = compareGeneration(retainedAtRead, firstPage);
  if (change < 0) return retainedAtRead!;
  if (change > 0) return firstPage;
  if (!firstPage.data.length) return retainedAtRead ?? firstPage;

  // Ordinary background reads stop at three pages. An explicit cancellation
  // needs coverage through the affected Turn, even if the tail overlaps.
  const through = previous?.refreshThrough ?? previousTail;
  const pages = [firstPage];
  let oldest = firstPage;
  while (through && oldest.nextCursor && oldest.data[0].completedEventSeq > through &&
    (previous?.refreshThrough !== undefined || pages.length < 3)) {
    const page = chronological(await getSessionHistory(sessionId, computerId, oldest.nextCursor, true));
    if (stale()) return cached() ?? EMPTY_HISTORY;
    if (compareGeneration(firstPage, page) !== 0) throw new Error("Session history changed while refreshing.");
    if (!page.data.length || page.data[0].completedEventSeq >= oldest.data[0].completedEventSeq) break;
    pages.push(page);
    oldest = page;
  }
  const fresh = pages.length === 1 ? firstPage : {
    ...firstPage, data: pages.reverse().flatMap(page => page.data), nextCursor: oldest.nextCursor,
  };

  const retained = cached();
  const finalChange = compareGeneration(retained, firstPage);
  if (finalChange < 0) return retained!;
  if (finalChange > 0 || !retained?.data.length) return firstPage;
  const known = new Set(retained.data.map(turn => turn.identity.turnId));
  const overlap = fresh.data.some(turn => known.has(turn.identity.turnId));
  const merged: CachedHistory = mergeHistoryPages(retained, overlap ? fresh : firstPage);
  if (merged.refreshThrough !== undefined && hasHistoryTurn(fresh, merged.refreshThrough)) delete merged.refreshThrough;
  return overlap ? merged : {
    ...merged,
    nextCursor: firstPage.nextCursor ?? retained.nextCursor,
  };
}

export function hasHistoryTurn(history: SessionHistoryResponse, terminal: number) {
  return history.data.some(turn => turn.completedEventSeq === terminal);
}

/** Both arguments cover contiguous ranges in the same reset generation. */
export function mergeHistoryPages(previous: SessionHistoryResponse | undefined, incoming: SessionHistoryResponse): SessionHistoryResponse {
  if (!previous?.data.length) return chronological(incoming);
  if (!incoming.data.length) {
    // Merge-only: an empty paginated/stale page within the same generation never drops retained turns.
    return chronological(previous);
  }
  const oldest = previous.data[0].completedEventSeq <= incoming.data[0].completedEventSeq ? previous : incoming;
  const newest = previous.data.at(-1)!.completedEventSeq > incoming.data.at(-1)!.completedEventSeq ? previous : incoming;
  const turns = new Map(previous.data.map(turn => [turn.identity.turnId, turn]));
  for (const turn of incoming.data) turns.set(turn.identity.turnId, turn);
  return {
    ...previous,
    ...incoming,
    data: [...turns.values()].sort((left, right) => left.completedEventSeq - right.completedEventSeq),
    nextCursor: oldest.nextCursor,
    lastStableEventId: newest.lastStableEventId,
  };
}

export function chronological(page: SessionHistoryResponse): SessionHistoryResponse {
  return { ...page, data: [...page.data].sort((left, right) => left.completedEventSeq - right.completedEventSeq) };
}

/** Move one durable terminal from the live reducer into the same history cache. */
export function appendHistoryTurn(history: SessionHistoryResponse | undefined, turn: SessionHistoryResponse["data"][number], eventId: string): SessionHistoryResponse {
  const known = history?.data.find(entry => entry.identity.turnId === turn.identity.turnId);
  const notices = new Map([...(known?.notices ?? []), ...turn.notices].map(notice => [notice.eventId, notice]));
  const assigned = new Set(turn.precedingNotices.length
    ? history?.data.flatMap(entry => entry.precedingNotices.map(notice => notice.eventId))
    : []);
  const precedingNotices = [...(known?.precedingNotices ?? []),
    ...turn.precedingNotices.filter(notice => !assigned.has(notice.eventId))];
  const completed = { ...turn, automationInput: turn.automationInput ?? known?.automationInput ?? null,
    precedingNotices: precedingNotices.sort((left, right) => left.eventSeq - right.eventSeq),
    notices: [...notices.values()].sort((left, right) => left.eventSeq - right.eventSeq) };
  const data = [...(history?.data.filter(entry => entry.identity.turnId !== turn.identity.turnId) ?? []), completed]
    .sort((left, right) => left.completedEventSeq - right.completedEventSeq);
  return { ...history, data, nextCursor: history?.nextCursor ?? null,
    lastStableEventId: !history?.data.length || turn.completedEventSeq >= history.data.at(-1)!.completedEventSeq ? eventId : history.lastStableEventId };
}

export function appendHistoryNotice(history: SessionHistoryResponse | undefined, event: import("@talos/sdk-browser").TimelineEvent) {
  if (!history || event.event.type !== "systemNotice") return history;
  const { identity, notice } = event.event.data;
  const field = notice.content.type === "gitPlacement" ? "precedingNotices" : "notices";
  return { ...history, data: history.data.map(turn => turn.identity.turnId === identity.turnId &&
    !turn[field].some(notice => notice.eventId === event.eventId)
    ? { ...turn, [field]: [...turn[field], event].sort((left, right) => left.eventSeq - right.eventSeq) } : turn) };
}
