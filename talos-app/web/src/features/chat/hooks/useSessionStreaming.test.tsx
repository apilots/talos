// @vitest-environment jsdom

import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { act, cleanup, renderHook } from "@testing-library/react";
import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { timelineDisconnected, timelineRecovered } from "../timeline-recovery";
import { useSessionStreaming } from "./useSessionStreaming";
import { bumpSessionGeneration, resetSessionGenerationRegistry, sessionGenerationScopeKey } from "./rowIdentityLedger";

vi.hoisted(() => {
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: () => null,
      setItem: () => undefined,
      removeItem: () => undefined,
    },
  });
});

const mocks = vi.hoisted(() => ({
  cancelActiveTurn: vi.fn<typeof import("../api")["cancelActiveTurn"]>(),
  startTimelineTurn: vi.fn<typeof import("../api")["startTimelineTurn"]>(),
  retryTimelineTurn: vi.fn<typeof import("../api")["retryTimelineTurn"]>(),
  invalidateSessionQueries: vi.fn(),
}));

vi.mock("../api", () => ({
  cancelActiveTurn: mocks.cancelActiveTurn,
  startTimelineTurn: mocks.startTimelineTurn,
  retryTimelineTurn: mocks.retryTimelineTurn,
  isActiveTurnRunningError: () => false,
}));

vi.mock("./useSessionQueryInvalidation", () => ({
  useSessionQueryInvalidation: () => ({
    invalidateSessionQueries: mocks.invalidateSessionQueries,
  }),
}));

describe("useSessionStreaming", () => {
  afterEach(cleanup);

  beforeEach(() => {
    resetSessionGenerationRegistry();
    useAppStore.setState({ streams: {}, transientStatuses: {} });
    mocks.startTimelineTurn.mockReset();
    mocks.retryTimelineTurn.mockReset().mockImplementation((_request, onAccepted) => {
      onAccepted?.("retry-message");
      return Promise.resolve("retry-message");
    });
    mocks.cancelActiveTurn.mockReset().mockResolvedValue(undefined);
    mocks.invalidateSessionQueries.mockReset().mockResolvedValue(undefined);
  });

  it.each(["goal", "loop"] as const)("preserves this request's %s selection through admission", async (mode) => {
    let accept!: () => void;
    mocks.startTimelineTurn.mockImplementation((_request, onAccepted) => new Promise<string>((resolve) => {
      accept = () => { onAccepted?.("canonical-input"); resolve("canonical-input"); };
    }));
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    const request = { sessionId: "session-1", input: { content: [{ type: "skillSelection" as const, name: mode, path: `/real/${mode}/SKILL.md` }, { type: "text" as const, text: "Original task" }] }, modelSelection: null, userPermissionMode: null, projectId: null, currentDirectory: null, clientRequestId: null };
    let sending!: Promise<void>;
    await act(() => { sending = result.current.sendText("Original task", request);  return Promise.resolve(); });
    const pending = useAppStore.getState().streams["session-1"]?.pendingInput;
    expect(pending).toMatchObject({ text: "Original task", activationMode: mode, phase: "local" });
    expect(typeof pending?.clientRequestId).toBe("string");
    expect(pending?.clientRequestId?.length).toBeGreaterThan(0);
    expect(mocks.startTimelineTurn).toHaveBeenCalledWith(
      { ...request, clientRequestId: pending!.clientRequestId },
      expect.any(Function),
    );
    await act(async () => { accept(); await sending; });
    expect(useAppStore.getState().streams["session-1"]?.pendingInput).toMatchObject({ text: "Original task", activationMode: mode, phase: "accepted", serverMessageId: "canonical-input" });
    expect(result.current.isStreaming).toBe(true);
  });

  it("shows a start error and clears the pending response state", async () => {
    mocks.startTimelineTurn.mockRejectedValue(
      new Error("Storage error: no such column: latest_turn_seq"),
    );
    const wrapper = createQueryWrapper();
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });

    await act(async () => {
      await result.current.sendText("hello").catch(() => undefined);
    });

    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      connectionState: "idle",
      error: { code: "internalError", localization: null, message: "Storage error: no such column: latest_turn_seq" },
      isStreaming: false,
      pendingInput: undefined,
    });
    expect(useAppStore.getState().transientStatuses["session-1"]).toBe("error");
  });

  it("retains unassigned placement notices when submitting a new Turn", async () => {
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    const event = {
      eventId: "ev_20", eventSeq: 20, persistedAt: 20,
      event: { type: "systemNotice", data: {
        identity: { sessionId: "session-1", turnId: "unadmitted" }, occurredAt: 20,
        notice: { level: "error", content: { type: "gitPlacement", data: {
          operationId: "placement", action: "branch",
          status: { kind: "failed", error: { code: "conflict", message: "Placement failed", localization: null } },
        } } },
      } },
    } as const;
    useAppStore.getState().setStreamMeta("session-1", {
      lastEventId: event.eventId, lastEventSeq: event.eventSeq, pendingPlacementNotices: [event],
    });
    mocks.startTimelineTurn.mockResolvedValue("canonical-input");
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    await act(async () => { await result.current.sendText("next question"); });
    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      lastEventId: event.eventId, pendingPlacementNotices: [event],
    });
  });

  it("leaves the automatically dispatched next Turn owned by its events", async () => {
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    mocks.startTimelineTurn.mockImplementation(() => {
      useAppStore.getState().setStreamMeta("session-1", {
        activeTurnId: "queued-turn", activeMessageId: "queued-message",
        isStreaming: true, connectionState: "streaming",
      });
     return Promise.resolve("canonical-input"); });
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    await act(async () => { await result.current.sendText("first question"); });
    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      activeTurnId: "queued-turn", activeMessageId: "queued-message",
      isStreaming: true, connectionState: "streaming",
    });
  });

  it.each([true, false])("clears reconnect controls after stopping offline (success: %s)", async (success) => {
    const store = useAppStore.getState();
    store.setStreamMeta("session-1", { isStreaming: true, activeTurnId: "turn-1", reconnectAttempt: 4, showReconnectControls: true });
    if (success) mocks.invalidateSessionQueries.mockImplementationOnce(() => store.resetLiveResponse("session-1"));
    else mocks.cancelActiveTurn.mockRejectedValueOnce(new Error("Stop failed"));
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper: createQueryWrapper() });
    await act(() => result.current.stopResponse("turn-1").catch(() => undefined));
    const stream = () => useAppStore.getState().streams["session-1"];
    expect(stream()).toMatchObject({ isStreaming: false, connectionState: "idle", showReconnectControls: false });
    expect(stream()?.reconnectAttempt).toBeUndefined();
    if (!success) act(() => timelineDisconnected("session-1", 5, { code: "internalError", message: "Offline", localization: null }));
    act(() => timelineRecovered("session-1"));
    expect(stream()?.error?.message).toBe(success ? undefined : "Stop failed");
    expect(mocks.retryTimelineTurn).not.toHaveBeenCalled();
  });

  it("keeps cancelling while the terminal refresh is pending", async () => {
    const wrapper = createQueryWrapper();
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });

    await act(async () => {
      await result.current.stopResponse("turn-1");
    });

    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      connectionState: "cancelling",
      isStreaming: true,
    });
    expect(mocks.invalidateSessionQueries).toHaveBeenCalledOnce();
  });

  it("reuses the failed source and client ID after a Retry admission timeout", async () => {
    const state = useAppStore.getState();
    state.setStreamMeta("sess-1", { activeMessageId: "failed", activeInput: { text: "Retry me", fileIds: [] } });
    mocks.retryTimelineTurn.mockRejectedValueOnce(new Error("Timeout"));
    const { result } = renderHook(() => useSessionStreaming("sess-1"), { wrapper: createQueryWrapper() });
    await act(async () => { await expect(result.current.retryResponse()).rejects.toThrow("Timeout"); });
    expect(result.current.canRetryResponse).toBe(true);
    await act(() => result.current.retryResponse());
    const [first, second] = mocks.retryTimelineTurn.mock.calls;
    expect(second[0]).toEqual(first[0]);
    expect(second[0]).toMatchObject({ retryOfMessageId: "failed" });
  });

  it("does not refresh the Session when Retry admission is rejected", async () => {
    useAppStore.getState().setStreamMeta("sess-1", {
      activeMessageId: "missing", activeInput: { text: "Retry me", fileIds: [] },
    });
    mocks.retryTimelineTurn.mockRejectedValueOnce(new Error("Missing source"));
    const { result } = renderHook(() => useSessionStreaming("sess-1"), { wrapper: createQueryWrapper() });
    await act(async () => { await expect(result.current.retryResponse()).rejects.toThrow("Missing source"); });
    expect(mocks.invalidateSessionQueries).not.toHaveBeenCalled();
  });

  it("does not inherit a selected source into the existing text-only Retry payload", async () => {
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    useAppStore.getState().setStreamMeta("session-1", { activeMessageId: "original", activeInput: { text: "Original task", fileIds: [], activationMode: "goal" } });
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    await act(async () => { await result.current.retryResponse(); });
    expect(useAppStore.getState().streams["session-1"]?.pendingInput).not.toHaveProperty("activationMode");
    expect(mocks.retryTimelineTurn.mock.calls[0]?.[0].input.content).toEqual([{ type: "text", text: "Original task" }]);
  });

  it("accepts an attachment-only retry before completion and keeps real cancellation available", async () => {
    const wrapper = createQueryWrapper();
    useAppStore.getState().setStreamMeta("session-1", {
      lastEventId: "ev_20", lastEventSeq: 20,
      activeMessageId: "message-1",
      activeClientMessageId: "client-1",
      activeInput: { text: "", fileIds: ["file-2", "file-1"] },
    });
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    await act(async () => { await result.current.retryResponse(); });
    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      lastEventId: "ev_20", lastEventSeq: 20,
      isStreaming: true,
      activeMessageId: "retry-message",
      pendingInput: { text: "", fileIds: ["file-2", "file-1"], phase: "accepted", serverMessageId: "retry-message" },
    });
    expect(mocks.retryTimelineTurn).toHaveBeenCalledWith({
      sessionId: "session-1", clientMessageId: useAppStore.getState().streams["session-1"]?.activeClientMessageId, retryOfMessageId: "message-1",
      input: { content: [{ type: "file", fileId: "file-2" }, { type: "file", fileId: "file-1" }] },
    }, expect.any(Function));
    expect(mocks.retryTimelineTurn.mock.calls[0]?.[0].clientMessageId).not.toBe("client-1");
    expect(result.current.isCancelling).toBe(false);
    await act(() => result.current.stopResponse("retry-turn"));
    expect(mocks.cancelActiveTurn).toHaveBeenCalledWith("session-1", "retry-turn");
  });

  it("resolves send at admission while retaining the accepted live input", async () => {
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    mocks.startTimelineTurn.mockImplementation((_request, onAccepted) => {
      onAccepted?.("message-1");
      return Promise.resolve("message-1");
    });
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });
    await act(() => result.current.sendText("hello"));
    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      isStreaming: true, activeMessageId: "message-1",
      pendingInput: { text: "hello", phase: "accepted", serverMessageId: "message-1" },
    });
  });

  it("ignores a late ACK and late error after a session generation change (clear)", async () => {
    let resolveAck!: (messageId: string) => void;
    let triggerAccepted!: (messageId: string) => void;
    mocks.startTimelineTurn.mockImplementationOnce((_request, onAccepted) => {
      triggerAccepted = onAccepted!;
      return new Promise<string>((resolve) => { resolveAck = resolve; });
    });

    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });

    let sending!: Promise<void>;
    await act(() => {
      sending = result.current.sendText("stale message");
      return Promise.resolve();
    });

    // Clear advances generation and resets stream
    act(() => {
      const scopeKey = sessionGenerationScopeKey(connectionScope(useAppStore.getState().connection), "session-1");
      const nextGen = bumpSessionGeneration(scopeKey);
      useAppStore.getState().resetStream("session-1", { clearIdentities: true, historyGeneration: nextGen });
    });

    // Late ACK from prior generation must be ignored
    await act(async () => {
      triggerAccepted("late-msg-from-old-gen");
      resolveAck("late-msg-from-old-gen");
      await sending;
    });

    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      isStreaming: false,
      connectionState: "idle",
      historyGeneration: 1,
    });
    expect(useAppStore.getState().streams["session-1"]?.activeMessageId).toBeUndefined();
    expect(useAppStore.getState().streams["session-1"]?.pendingInput).toBeUndefined();
  });

  it("allocates a distinct clientMessageId and rowKey when retrying an already-failed Turn", async () => {
    mocks.startTimelineTurn.mockImplementationOnce((_request, onAccepted) => {
      onAccepted?.("failed-message-1");
      return Promise.resolve("failed-message-1");
    });
    const wrapper = createQueryWrapper(new QueryClient({ defaultOptions: { mutations: { retry: false } } }));
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper });

    await act(() => result.current.sendText("first attempt"));
    const originalClientMessageId = useAppStore.getState().streams["session-1"]?.activeClientMessageId;
    expect(originalClientMessageId).toBeTruthy();

    // Retry of the already-failed Turn must get a fresh clientMessageId & rowKey (no collision with failed-message-1)
    await act(() => result.current.retryResponse());
    const retryClientMessageId = useAppStore.getState().streams["session-1"]?.activeClientMessageId;
    expect(retryClientMessageId).toBeTruthy();
    expect(retryClientMessageId).not.toBe(originalClientMessageId);

    const identities = useAppStore.getState().streams["session-1"]?.rowIdentities;
    expect(identities?.byMessageId["failed-message-1"]).toBe(originalClientMessageId);
    expect(identities?.byMessageId["retry-message"]).toBe(retryClientMessageId);
  });

  it("fences a late original ACK after Retry even if the original row was not bound", async () => {
    let oldAck!: (id: string) => void;
    let completeOld!: (id: string) => void;
    mocks.startTimelineTurn.mockImplementationOnce((_request, onAccepted) => {
      oldAck = onAccepted!;
      return new Promise(resolve => { completeOld = resolve; });
    });
    const { result } = renderHook(() => useSessionStreaming("session-1"), { wrapper: createQueryWrapper() });
    let sending!: Promise<void>;
    await act(() => { sending = result.current.sendText("retry this"); return Promise.resolve(); });
    const original = useAppStore.getState().streams["session-1"].activeClientMessageId;
    act(() => useAppStore.getState().setStreamMeta("session-1", { activeMessageId: "old", isStreaming: false }));
    await act(() => result.current.retryResponse());
    const retried = useAppStore.getState().streams["session-1"];
    expect(retried.activeClientMessageId).not.toBe(original);
    expect(retried.activeMessageId).toBe("retry-message");
    await act(async () => { oldAck("old"); completeOld("old"); await sending; });
    const after = useAppStore.getState().streams["session-1"];
    expect(after.activeMessageId).toBe("retry-message");
    expect(after.rowIdentities?.byMessageId["retry-message"]).toBe(retried.activeClientMessageId);
  });

});
