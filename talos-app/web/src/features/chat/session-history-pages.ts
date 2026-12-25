import type { SessionHistoryResponse } from "@talos/sdk-browser";
import { getSessionHistory } from "./api";
import {
  bumpSessionGeneration,
  getSessionGeneration,
  readProtocolHistoryGeneration,
} from "./hooks/sessionStreamingLedger";

/** Preserve loaded Turns while refreshing only newly completed history. */
export async function refreshSessionHistory(sessionId: string, computerId: string | undefined, cached: () => SessionHistoryResponse | undefined) {
  const startGeneration = getSessionGeneration(sessionId);
  const previous = cached();
  const firstPage = await getSessionHistory(sessionId, computerId, null, true);
  const currentGeneration = getSessionGeneration(sessionId);
  const firstPageGeneration = readProtocolHistoryGeneration(firstPage);
  if (firstPageGeneration !== undefined) {
    if (firstPageGeneration < currentGeneration) {
      return cached() ?? chronological(firstPage);
    }
    if (firstPageGeneration > currentGeneration) {
      bumpSessionGeneration(sessionId, firstPageGeneration);
      return chronological(firstPage);
    }
  } else if (currentGeneration !== startGeneration) {
    // Session generation advanced (e.g. clear) while this read was in flight.
    return cached() ?? { data: [], nextCursor: null, lastStableEventId: null };
  }
  let fresh = firstPage;
  if (!previous?.data.length) {
    const retained = cached();
    return retained?.data.length ? mergeHistoryPages(chronological(fresh), retained) : chronological(fresh);
  }
  if (!fresh.data.length) return chronological(fresh);
  const previousTail = previous.data.at(-1)!.completedEventSeq;
  // Bound background work; the first-page cursor keeps earlier Turns reachable.
  const maxRefreshPages = 3;
  let pagesRead = 1;
  while (pagesRead < maxRefreshPages && fresh.nextCursor && fresh.data.at(-1)!.completedEventSeq > previousTail) {
    const page = await getSessionHistory(sessionId, computerId, fresh.nextCursor, true);
    if (getSessionGeneration(sessionId) !== startGeneration) {
      return cached() ?? { data: [], nextCursor: null, lastStableEventId: null };
    }
    fresh = { ...fresh, data: [...fresh.data, ...page.data], nextCursor: page.nextCursor };
    pagesRead += 1;
  }
  const retained = cached();
  return hasHistoryTurn(fresh, previousTail) && retained && hasHistoryTurn(retained, previousTail)
    ? mergeHistoryPages(retained, chronological(fresh)) : chronological(firstPage);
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
  return { data, nextCursor: history?.nextCursor ?? null,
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
