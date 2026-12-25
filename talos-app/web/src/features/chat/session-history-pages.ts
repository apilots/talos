import type { SessionHistoryResponse } from "@talos/sdk-browser";
import { getSessionHistory } from "./api";
import { getSessionGeneration, sessionGenerationScopeKey } from "./hooks/rowIdentityLedger";

const EMPTY_HISTORY: SessionHistoryResponse = { data: [], nextCursor: null, lastStableEventId: null };

/** Preserve loaded Turns while refreshing only newly completed history. */
export async function refreshSessionHistory(
  sessionId: string,
  computerId: string | undefined,
  cached: () => SessionHistoryResponse | undefined,
  connectionKey = "",
) {
  const scopeKey = sessionGenerationScopeKey(connectionKey, sessionId, computerId);
  const startGeneration = getSessionGeneration(scopeKey);
  const previous = cached();
  const previousTail = previous?.data.at(-1)?.completedEventSeq ?? 0;

  const firstPage = await getSessionHistory(sessionId, computerId, null, true);
  if (getSessionGeneration(scopeKey) !== startGeneration) {
    // Session generation advanced (e.g. clear) while this read was in flight.
    return cached() ?? EMPTY_HISTORY;
  }

  let fresh = firstPage;
  if (!previous?.data.length) {
    const retained = cached();
    return retained?.data.length ? mergeHistoryPages(chronological(fresh), retained) : chronological(fresh);
  }

  if (!fresh.data.length) {
    const retained = cached();
    const retainedTail = retained?.data.at(-1)?.completedEventSeq ?? 0;
    // Preserve turns appended locally during the request when the empty response lacks a generation bump.
    if (retained && retainedTail > previousTail) {
      return chronological(retained);
    }
    return chronological(fresh);
  }

  // Bound background work; the first-page cursor keeps earlier Turns reachable.
  const maxRefreshPages = 3;
  let pagesRead = 1;
  while (pagesRead < maxRefreshPages && fresh.nextCursor && fresh.data.at(-1)!.completedEventSeq > previousTail) {
    const page = await getSessionHistory(sessionId, computerId, fresh.nextCursor, true);
    if (getSessionGeneration(scopeKey) !== startGeneration) {
      return cached() ?? EMPTY_HISTORY;
    }
    fresh = { ...fresh, data: [...fresh.data, ...page.data], nextCursor: page.nextCursor };
    pagesRead += 1;
  }

  const retained = cached();
  if (hasHistoryTurn(fresh, previousTail) && retained && hasHistoryTurn(retained, previousTail)) {
    return mergeHistoryPages(retained, chronological(fresh));
  }

  const freshChronological = chronological(firstPage);
  const freshMaxSeq = freshChronological.data.at(-1)?.completedEventSeq ?? 0;
  const retainedTail = retained?.data.at(-1)?.completedEventSeq ?? 0;

  if (retained && freshMaxSeq < retainedTail) {
    // Never regress History or lastStableEventId to an older same-generation snapshot.
    const newerThanFresh = retained.data.filter((turn) => turn.completedEventSeq > freshMaxSeq);
    if (hasHistoryTurn(retained, freshMaxSeq) || !freshChronological.nextCursor) {
      return mergeHistoryPages(retained, freshChronological);
    }
    // Non-overlapping cap with an even newer concurrent terminal: keep server's nextCursor to the gap.
    return {
      data: [...freshChronological.data, ...newerThanFresh].sort((a, b) => a.completedEventSeq - b.completedEventSeq),
      nextCursor: freshChronological.nextCursor,
      lastStableEventId: retained.lastStableEventId ?? freshChronological.lastStableEventId,
    };
  }

  // At the 3-page cap without overlap, keep firstPage's server nextCursor so the gap stays loadable.
  return freshChronological;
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
