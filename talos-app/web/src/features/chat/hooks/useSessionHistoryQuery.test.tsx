// @vitest-environment jsdom
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { QueryClient } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { TalosApiError, type SessionHistoryResponse } from "@talos/sdk-browser";
import { appendHistoryTurn, refreshSessionHistory } from "../session-history-pages";
import { chatKeys, useSessionHistoryQuery, useConnectionKey } from "./useChatQueries";
import { bumpSessionGeneration, resetSessionGenerationRegistry, sessionGenerationScopeKey } from "./rowIdentityLedger";
import { sessionHistory } from "../__tests__/streaming-fixtures";

const mocks = vi.hoisted(() => ({ read: vi.fn<typeof import("../api").getSessionHistory>() }));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), getSessionHistory: mocks.read }));
vi.mock("@/shared/store/app-store", () => ({
  useAppStore: (select: (state: Record<string, unknown>) => unknown) => select({ connection: {}, selectedComputers: {} }),
}));
afterEach(() => { cleanup(); mocks.read.mockReset(); resetSessionGenerationRegistry(); });
function harness() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, retryDelay: 0, gcTime: 0 } } });
  return createQueryWrapper(client);
}
function page(seq: number, nextCursor: string | null, historyGeneration = 0): SessionHistoryResponse {
  const value = sessionHistory([]);
  value.data[0].completedEventSeq = seq;
  value.data[0].identity.turnId = `turn-${seq}`;
  return { ...value, historyGeneration, nextCursor, lastStableEventId: `ev_${seq}` };
}
it("recovers the initial live replay cursor after a transient timeout", async () => {
  mocks.read.mockRejectedValueOnce(new TalosApiError({ code: "timeout", message: "Timeout", localization: null }))
    .mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  expect(result.current.data?.lastStableEventId).toBe("ev_10");
  expect(mocks.read).toHaveBeenCalledTimes(2);
});

it.each(["serviceUnavailable", "conflict"] as const)("stops after a single retry for %s", async code => {
  const error = new TalosApiError({ code, message: "Unavailable", localization: null });
  mocks.read.mockRejectedValue(error);
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.error).toBe(error));
  expect(mocks.read).toHaveBeenCalledTimes(2);
});

it.each([
  new TalosApiError({ code: "permissionDenied", message: "Denied", localization: null }),
  new TalosApiError({ code: "conflict", message: "Removed", localization: { type: "computerRegistrationRemoved" } }),
])("preserves business failures without retrying ($code)", async error => {
  mocks.read.mockRejectedValue(error);
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.error).toBe(error));
  expect(mocks.read).toHaveBeenCalledOnce();
});

it("loads the latest page first and prepends older Turns without rewinding live replay", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "older")).mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  expect(mocks.read).toHaveBeenCalledExactlyOnceWith("session-1", undefined, null, true);
  expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([20]);
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(mocks.read).toHaveBeenLastCalledWith("session-1", undefined, "older"));
  await waitFor(() => expect(result.current.data).toMatchObject({
    data: [{ completedEventSeq: 10 }, { completedEventSeq: 20 }], lastStableEventId: "ev_20", nextCursor: null,
  }));
});
it("keeps visible history and live readiness after an older-page failure and permits retry", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "older")).mockRejectedValueOnce(new Error("older unavailable")).mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.olderPageError).toBeInstanceOf(Error));
  expect([result.current.isSuccess, result.current.error, result.current.data?.lastStableEventId]).toEqual([true, null, "ev_20"]);
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.data?.data).toHaveLength(2));
});
it("refreshes only the newest segment without dropping the oldest loaded Turn", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "old-cut")).mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.data?.data).toHaveLength(2));
  mocks.read.mockResolvedValueOnce({ ...page(30, "new-cut"), data: [page(30, null).data[0], page(20, null).data[0]] });
  await act(() => result.current.refetch());
  expect(mocks.read).toHaveBeenCalledTimes(3);
  await waitFor(() => expect(result.current.data).toMatchObject({
    data: [{ completedEventSeq: 10 }, { completedEventSeq: 20 }, { completedEventSeq: 30 }], lastStableEventId: "ev_30", nextCursor: null,
  }));
});
it("fills a new multi-page gap before merging retained history", async () => {
  mocks.read.mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  mocks.read.mockResolvedValueOnce(page(30, "gap")).mockResolvedValueOnce({ ...page(20, null), data: [page(20, null).data[0], page(10, null).data[0]] });
  await act(() => result.current.refetch());
  expect(mocks.read).toHaveBeenLastCalledWith("session-1", undefined, "gap", true);
  await waitFor(() => expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([10, 20, 30]));
});
it("discards retained history when clear removes the previous terminal", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "old"));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  mocks.read.mockResolvedValueOnce({ historyGeneration: 1, data: [], nextCursor: null, lastStableEventId: null });
  await act(() => result.current.refetch());
  await waitFor(() => expect(result.current.data).toEqual({ historyGeneration: 1, data: [], nextCursor: null, lastStableEventId: null }));
});
it("keeps live readiness after a background refresh fails", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "old"));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  mocks.read.mockRejectedValueOnce(new Error("head unavailable"));
  await act(() => result.current.refetch());
  await waitFor(() => expect(result.current.error).toBeInstanceOf(Error));
  expect(result.current.isSuccess).toBe(true);
});

it("ignores an older page that completes after clear replaced the cached boundary", async () => {
  let finishOlder!: (value: SessionHistoryResponse) => void;
  mocks.read.mockResolvedValueOnce(page(20, "old"))
    .mockImplementationOnce(() => new Promise(resolve => { finishOlder = resolve; }))
    .mockResolvedValueOnce({ historyGeneration: 1, data: [], nextCursor: null, lastStableEventId: null });
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.isFetchingNextPage).toBe(true));
  await act(() => result.current.refetch());
  await act(async () => { finishOlder(page(10, null)); await Promise.resolve(); });
  await waitFor(() => expect(result.current.isFetchingNextPage).toBe(false));
  expect(result.current.data?.data).toEqual([]);
});

it("preserves a subscribed completion delivered while the initial History read is pending", async () => {
  let finish!: (value: SessionHistoryResponse) => void;
  mocks.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = createQueryWrapper(client);
  const { result } = renderHook(() => ({ query: useSessionHistoryQuery("session-1"), scope: useConnectionKey() }), { wrapper });
  await waitFor(() => expect(mocks.read).toHaveBeenCalledOnce());
  act(() => { client.setQueryData(chatKeys.sessionHistory(result.current.scope, "session-1"), appendHistoryTurn(undefined, page(30, null).data[0], "ev_30")); });
  await act(async () => { finish(page(20, "older")); await Promise.resolve(); });
  await waitFor(() => expect(result.current.query.data).toMatchObject({
    data: [{ completedEventSeq: 20 }, { completedEventSeq: 30 }], nextCursor: "older", lastStableEventId: "ev_30",
  }));
});

it("loads another Session's older page while the previous Session's request is pending", async () => {
  let finishOlder!: (value: SessionHistoryResponse) => void;
  mocks.read.mockResolvedValueOnce(page(20, "older-a"))
    .mockImplementationOnce(() => new Promise(resolve => { finishOlder = resolve; }))
    .mockResolvedValueOnce(page(40, "older-b"))
    .mockResolvedValueOnce(page(30, null));
  const { result, rerender } = renderHook(({ sessionId }) => useSessionHistoryQuery(sessionId), {
    initialProps: { sessionId: "session-a" }, wrapper: harness(),
  });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.isFetchingNextPage).toBe(true));
  rerender({ sessionId: "session-b" });
  await waitFor(() => expect(result.current.data?.nextCursor).toBe("older-b"));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(mocks.read).toHaveBeenLastCalledWith("session-b", undefined, "older-b"));
  await waitFor(() => expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([30, 40]));
  await act(async () => { finishOlder(page(10, null)); await Promise.resolve(); });
  expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([30, 40]);
});

it("discards an older-page error when clear replaces its cached boundary", async () => {
  mocks.read.mockResolvedValueOnce(page(20, "older"))
    .mockRejectedValueOnce(new Error("older unavailable"))
    .mockResolvedValueOnce(page(40, null, 1));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  act(() => result.current.fetchNextPage());
  await waitFor(() => expect(result.current.olderPageError).toBeInstanceOf(Error));
  await act(() => result.current.refetch());
  await waitFor(() => expect(result.current.data?.data[0].completedEventSeq).toBe(40));
  expect(result.current.olderPageError).toBeNull();
});

it("bounds a refresh and keeps all earlier Turns reachable through paging", async () => {
  mocks.read.mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  mocks.read.mockResolvedValueOnce(page(100, "page-2"))
    .mockResolvedValueOnce(page(90, "page-3"))
    .mockResolvedValueOnce(page(80, "page-4"))
    .mockResolvedValueOnce(page(90, "page-3"))
    .mockResolvedValueOnce(page(80, "page-4"))
    .mockResolvedValueOnce(page(70, null));
  await act(() => result.current.refetch());
  await waitFor(() => expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([10, 100]));
  expect(result.current.data?.nextCursor).toBe("page-2");
  expect(mocks.read).toHaveBeenCalledTimes(4);
  for (const count of [3, 4, 5]) {
    act(() => result.current.fetchNextPage());
    await waitFor(() => expect(result.current.data?.data).toHaveLength(count));
  }
  expect(result.current.data?.data.map(turn => turn.completedEventSeq)).toEqual([10, 70, 80, 90, 100]);
});

it("keeps only the newest page when a replacement generation ends without overlap", async () => {
  mocks.read.mockResolvedValueOnce(page(10, null));
  const { result } = renderHook(() => useSessionHistoryQuery("session-1"), { wrapper: harness() });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  mocks.read.mockResolvedValueOnce(page(100, "page-2", 1));
  await act(() => result.current.refetch());
  await waitFor(() => expect(result.current.data).toEqual(page(100, "page-2", 1)));
});

it("rejects an in-flight older page after clear bumps historyGeneration even when the new generation has the same boundary seq", async () => {
  let finishOlder!: (value: SessionHistoryResponse) => void;
  mocks.read
    .mockResolvedValueOnce(page(20, "old-cursor"))
    .mockImplementationOnce(() => new Promise(resolve => { finishOlder = resolve; }));

  const client = new QueryClient({ defaultOptions: { queries: { retry: false, retryDelay: 0, gcTime: 0 } } });
  const wrapper = createQueryWrapper(client);
  const { result } = renderHook(() => ({ query: useSessionHistoryQuery("session-1"), scope: useConnectionKey() }), { wrapper });
  await waitFor(() => expect(result.current.query.isSuccess).toBe(true));

  // Start paging in generation 0
  act(() => result.current.query.fetchNextPage());
  await waitFor(() => expect(result.current.query.isFetchingNextPage).toBe(true));

  // Clear bumps generation to 1, and a new turn in generation 1 happens to have seq 20
  act(() => {
    bumpSessionGeneration(sessionGenerationScopeKey(result.current.scope, "session-1"));
    client.setQueryData(chatKeys.sessionHistory(result.current.scope, "session-1"), page(20, null));
  });

  // Stale generation-0 older page resolves — MUST be ignored!
  await act(async () => {
    finishOlder(page(10, null));
    await Promise.resolve();
  });

  expect(result.current.query.data?.data.map(t => t.completedEventSeq)).toEqual([20]);
});

it("discards stale-generation refresh responses even when cache is empty", async () => {
  let resolveRead!: (value: SessionHistoryResponse) => void;
  mocks.read.mockImplementationOnce(() => new Promise(resolve => { resolveRead = resolve; }));
  const scopeKey = sessionGenerationScopeKey("conn-1", "session-1");
  const pending = refreshSessionHistory("session-1", undefined, () => undefined, "conn-1");
  bumpSessionGeneration(scopeKey);
  resolveRead(page(20, null));
  await expect(pending).resolves.toEqual({ data: [], nextCursor: null, lastStableEventId: null });
});

it("preserves turns appended during refresh when server returns an empty or older page", async () => {
  let resolveEmpty!: (value: SessionHistoryResponse) => void;
  let cache: SessionHistoryResponse | undefined = page(10, null);
  mocks.read.mockImplementationOnce(() => new Promise(resolve => { resolveEmpty = resolve; }));
  const emptyPending = refreshSessionHistory("session-1", undefined, () => cache, "conn-1");
  cache = appendHistoryTurn(cache, page(30, null).data[0], "ev_30");
  resolveEmpty({ data: [], nextCursor: null, lastStableEventId: null });
  expect((await emptyPending).data.map(t => t.completedEventSeq)).toEqual([10, 30]);

  // Same-generation cache [10, 20] receiving older [10] never drops 20 or regresses lastStableEventId
  let resolveOlder!: (value: SessionHistoryResponse) => void;
  cache = { ...page(20, null), data: [page(10, null).data[0], page(20, null).data[0]] };
  mocks.read.mockImplementationOnce(() => new Promise(resolve => { resolveOlder = resolve; }));
  const olderPending = refreshSessionHistory("session-1", undefined, () => cache, "conn-1");
  resolveOlder(page(10, null));
  const olderResult = await olderPending;
  expect(olderResult.data.map(t => t.completedEventSeq)).toEqual([10, 20]);
  expect(olderResult.lastStableEventId).toBe("ev_20");
});

it("preserves the server nextCursor to the gap when a concurrent terminal arrives during a 3-page cap refresh", async () => {
  let resolveFirst!: (value: SessionHistoryResponse) => void;
  let cache: SessionHistoryResponse | undefined = page(10, null);
  mocks.read
    .mockImplementationOnce(() => new Promise(resolve => { resolveFirst = resolve; }))
    .mockResolvedValueOnce(page(90, "page-3"))
    .mockResolvedValueOnce(page(80, "page-4"));
  const pending = refreshSessionHistory("session-1", undefined, () => cache, "conn-1");
  // Concurrent terminal 20 arrives while refresh is in flight
  cache = appendHistoryTurn(cache, page(20, null).data[0], "ev_20");
  resolveFirst(page(100, "page-2"));
  const refreshed = await pending;
  expect(refreshed.data.map(t => t.completedEventSeq)).toEqual([10, 20, 100]);
  expect(refreshed.nextCursor).toBe("page-2");
  expect(refreshed.lastStableEventId).toBe("ev_100");
});


it("keeps same-generation history after an empty read without any concurrent append", async () => {
  const cache = { ...page(20, null), data: [page(10, null).data[0], page(20, null).data[0]] };
  mocks.read.mockResolvedValueOnce({ historyGeneration: 0, data: [], nextCursor: null, lastStableEventId: null });
  expect(await refreshSessionHistory("session-1", undefined, () => cache)).toEqual(cache);
});

it("initial read preserves the cursor into a gap despite an earlier concurrent terminal", async () => {
  const state: { cache?: SessionHistoryResponse } = {};
  let finish!: (value: SessionHistoryResponse) => void;
  mocks.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const reading = refreshSessionHistory("session-1", undefined, () => state.cache);
  state.cache = appendHistoryTurn(undefined, page(20, null).data[0], "ev_20");
  finish(page(100, "p2"));
  const result = await reading;
  expect(result.data.map(turn => turn.completedEventSeq)).toEqual([20, 100]);
  expect(result.nextCursor).toBe("p2");
});
