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

  let fresh = firstPage;
  // Bound background reads; retain the first page's cursor if coverage is
  // disjoint so manual pagination can still traverse the gap.
  for (let pagesRead = 1; previousTail && pagesRead < 3 && fresh.nextCursor &&
    fresh.data[0].completedEventSeq > previousTail; pagesRead += 1) {
    const page = await getSessionHistory(sessionId, computerId, fresh.nextCursor, true);
    if (stale()) return cached() ?? EMPTY_HISTORY;
    if (compareGeneration(firstPage, page) !== 0) throw new Error("Session history changed while refreshing.");
    fresh = chronological({ ...fresh, data: [...fresh.data, ...page.data], nextCursor: page.nextCursor });
  }

  const retained = cached();
  const finalChange = compareGeneration(retained, firstPage);
  if (finalChange < 0) return retained!;
  if (finalChange > 0 || !retained?.data.length) return firstPage;
  const overlap = fresh.data.some(turn => retained.data.some(known => known.identity.turnId === turn.identity.turnId));
  const merged = mergeHistoryPages(retained, overlap ? fresh : firstPage);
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
