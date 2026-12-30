// @vitest-environment jsdom

import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { timelineDisconnected, timelineRecovered } from "../timeline-recovery";
import { primaryOutcome, sessionHistory } from "../__tests__/streaming-fixtures";
import { interruptSession } from "../session-interrupt";
import { primaryProgress } from "../primary-progress";
import { chatKeys } from "./chat-query-keys";
import { useSessionStreaming } from "./useSessionStreaming";
import { bumpSessionGeneration, resetSessionGenerationRegistry, sessionGenerationScopeKey } from "./rowIdentityLedger";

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

function deferAdmission() {
  let accept!: (messageId: string) => void;
  mocks.startTimelineTurn.mockImplementationOnce((_request, onAccepted) => new Promise<string>(resolve => {
    accept = id => { onAccepted?.(id); resolve(id); };
  }));
  return (id: string) => accept(id);
}

function renderStream(client?: QueryClient) {
  return renderHook(() => useSessionStreaming("session-1"), { wrapper: createQueryWrapper(client) }).result;
}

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
    mocks.cancelActiveTurn.mockReset().mockResolvedValue({ type: "cancelled" });
    mocks.invalidateSessionQueries.mockReset().mockResolvedValue(undefined);
  });

  it.each([undefined, "goal", "loop"] as const)("retains live input through admission (activation: %s)", async (mode) => {
    const accept = deferAdmission();
    const result = renderStream();
    const request = mode && { sessionId: "session-1", input: { content: [{ type: "skillSelection" as const, name: mode, path: `/real/${mode}/SKILL.md` }, { type: "text" as const, text: "Original task" }] }, modelSelection: null, userPermissionMode: null, projectId: null, currentDirectory: null, clientRequestId: null };
    let sending!: Promise<void>;
    await act(() => { sending = result.current.sendText("Original task", request);  return Promise.resolve(); });
    const pending = useAppStore.getState().streams["session-1"]?.pendingInput;
    expect(pending).toMatchObject({ text: "Original task", phase: "local" });
    expect(pending?.activationMode).toBe(mode);
    expect(pending?.clientRequestId?.length).toBeGreaterThan(0);
    expect(mocks.startTimelineTurn).toHaveBeenCalledWith(
      expect.objectContaining({ ...request, clientRequestId: pending!.clientRequestId }),
      expect.any(Function),
    );
    await act(async () => { accept("canonical-input"); await sending; });
    expect(result.current.streamState?.activeMessageId).toBe("canonical-input");
    expect(result.current.streamState?.pendingInput).toMatchObject({ text: "Original task", phase: "accepted", serverMessageId: "canonical-input" });
    expect(result.current.streamState?.pendingInput?.activationMode).toBe(mode);
    expect(result.current.streamState?.isStreaming).toBe(true);
  });

  it("shows a start error and clears the pending response state", async () => {
    mocks.startTimelineTurn.mockRejectedValue(
      new Error("Storage error: no such column: latest_turn_seq"),
    );
    const result = renderStream();

    await act(async () => { await expect(result.current.sendText("hello")).rejects.toThrow("Storage error"); });

    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      connectionState: "idle",
      error: { code: "internalError", localization: null, message: "Storage error: no such column: latest_turn_seq" },
      isStreaming: false,
      pendingInput: undefined,
    });
    expect(useAppStore.getState().transientStatuses["session-1"]).toBe("error");
  });

  it("retains unassigned placement notices when submitting a new Turn", async () => {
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
    const result = renderStream();
    await act(async () => { await result.current.sendText("next question"); });
    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      lastEventId: event.eventId, pendingPlacementNotices: [event],
    });
  });

  it("leaves the automatically dispatched next Turn owned by its events", async () => {
    mocks.startTimelineTurn.mockImplementation(() => {
      useAppStore.getState().setStreamMeta("session-1", {
        activeTurnId: "queued-turn", activeMessageId: "queued-message",
        isStreaming: true, connectionState: "streaming",
      });
     return Promise.resolve("canonical-input"); });
    const result = renderStream();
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
    const result = renderStream();
    await act(() => result.current.stopResponse("turn-1").catch(() => undefined));
    const stream = () => useAppStore.getState().streams["session-1"];
    expect(stream()).toMatchObject({ isStreaming: false, connectionState: "idle", showReconnectControls: false });
    expect(stream()?.reconnectAttempt).toBeUndefined();
    if (!success) act(() => timelineDisconnected("session-1", { code: "internalError", message: "Offline", localization: null }));
    act(() => timelineRecovered("session-1"));
    expect(stream()?.error?.message).toBe(success ? undefined : "Stop failed");
    expect(mocks.retryTimelineTurn).not.toHaveBeenCalled();
    expect(mocks.invalidateSessionQueries).toHaveBeenCalledOnce();
  });

  it("refreshes the handoff when stopping delegated work without creating a live turn", async () => {
    const client = new QueryClient();
    const key = chatKeys.sessionHistory(connectionScope(useAppStore.getState().connection), "session-1");
    const history = sessionHistory([]);
    history.data[0].notices = [primaryOutcome(1, { kind: "handoff", requestId: "request-1", agentIds: ["peer"] }, "session-1")];
    client.setQueryData(key, history);
    const stale = client.prefetchQuery({ queryKey: key, queryFn: () => new Promise(() => {}) });
    await interruptSession(client, connectionScope(useAppStore.getState().connection), "session-1", { type: "request", id: "request-1" });
    expect(mocks.cancelActiveTurn).toHaveBeenCalledWith("session-1", "request-1");
    expect(client.getQueryState(key)).toMatchObject({ isInvalidated: true, fetchStatus: "idle" });
    await stale;
    expect(primaryProgress(client.getQueryData<typeof history>(key)).work.size).toBe(0);
    expect(useAppStore.getState().streams["session-1"]?.isStreaming).toBeFalsy();
  });

  it("exposes a stop failure for its remote Turn without creating a local stream", async () => {
    mocks.cancelActiveTurn.mockRejectedValueOnce(new Error("Stop failed"));
    const result = renderStream();
    await act(() => result.current.stopResponse("remote").catch(() => undefined));
    await waitFor(() => expect(result.current.stopError).toMatchObject({ turnId: "remote", error: { message: "Stop failed" } }));
    expect(result.current.streamState).toBeUndefined();
  });

  it("isolates a failed turn cancellation from a newer turn in the same session", async () => {
    useAppStore.getState().setStreamMeta("session-1", { activeTurnId: "old", isStreaming: true });
    const error = new Error("Stop failed");
    mocks.cancelActiveTurn.mockImplementationOnce(() => {
      useAppStore.getState().setStreamMeta("session-1", {
        activeTurnId: "new", isStreaming: true, connectionState: "streaming",
      });
      return Promise.reject(error);
    });
    const result = renderStream();
    await act(async () => {
      await expect(result.current.stopResponse("old")).rejects.toBe(error);
    });
    expect(result.current.streamState).toMatchObject({ activeTurnId: "new", isStreaming: true, connectionState: "streaming" });
    expect(result.current.streamState?.error).toBeUndefined();
  });

  it("keeps cancelling while the terminal refresh is pending", async () => {
    useAppStore.getState().setStreamMeta("session-1", { activeTurnId: "turn-1", isStreaming: true });
    const result = renderStream();

    await act(() => result.current.stopResponse("turn-1"));

    expect(useAppStore.getState().streams["session-1"]).toMatchObject({
      connectionState: "cancelling",
      isStreaming: true,
    });
    expect(mocks.invalidateSessionQueries).toHaveBeenCalledOnce();
  });

  it("reuses the failed source and client ID after a Retry admission timeout", async () => {
    const state = useAppStore.getState();
    state.setStreamMeta("session-1", { activeMessageId: "failed", activeInput: { text: "Retry me", fileIds: [] } });
    mocks.retryTimelineTurn.mockRejectedValueOnce(new Error("Timeout"));
    const result = renderStream();
    await act(async () => { await expect(result.current.retryResponse()).rejects.toThrow("Timeout"); });
    expect(result.current.canRetryResponse).toBe(true);
    await act(() => result.current.retryResponse());
    const [first, second] = mocks.retryTimelineTurn.mock.calls;
    expect(second[0]).toEqual(first[0]);
    expect(second[0]).toMatchObject({ retryOfMessageId: "failed" });
  });

  it("does not refresh the Session when Retry admission is rejected", async () => {
    useAppStore.getState().setStreamMeta("session-1", {
      activeMessageId: "missing", activeInput: { text: "Retry me", fileIds: [] },
    });
    mocks.retryTimelineTurn.mockRejectedValueOnce(new Error("Missing source"));
    const result = renderStream();
    await act(async () => { await expect(result.current.retryResponse()).rejects.toThrow("Missing source"); });
    expect(mocks.invalidateSessionQueries).not.toHaveBeenCalled();
  });

  it("does not inherit a selected source into the existing text-only Retry payload", async () => {
    useAppStore.getState().setStreamMeta("session-1", { activeMessageId: "original", activeInput: { text: "Original task", fileIds: [], activationMode: "goal" } });
    const result = renderStream();
    await act(async () => { await result.current.retryResponse(); });
    expect(useAppStore.getState().streams["session-1"]?.pendingInput).not.toHaveProperty("activationMode");
    expect(mocks.retryTimelineTurn.mock.calls[0]?.[0].input.content).toEqual([{ type: "text", text: "Original task" }]);
  });

  it("accepts an attachment-only retry before completion and keeps real cancellation available", async () => {
    useAppStore.getState().setStreamMeta("session-1", {
      lastEventId: "ev_20", lastEventSeq: 20,
      activeMessageId: "message-1",
      activeClientMessageId: "client-1",
      activeInput: { text: "", fileIds: ["file-2", "file-1"] },
    });
    const result = renderStream();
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
    expect(result.current.interrupts).toEqual([]);
    await act(() => result.current.stopResponse("retry-turn"));
    expect(mocks.cancelActiveTurn).toHaveBeenCalledWith("session-1", "retry-turn");
  });

  it("ignores a late ACK after a session generation change (clear)", async () => {
    const accept = deferAdmission();
    const result = renderStream();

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
      accept("late-msg-from-old-gen");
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
    const result = renderStream();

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
    const accept = deferAdmission();
    const result = renderStream();
    let sending!: Promise<void>;
    await act(() => { sending = result.current.sendText("retry this"); return Promise.resolve(); });
    const original = useAppStore.getState().streams["session-1"].activeClientMessageId;
    act(() => useAppStore.getState().setStreamMeta("session-1", { activeMessageId: "old", isStreaming: false }));
    await act(() => result.current.retryResponse());
    const retried = useAppStore.getState().streams["session-1"];
    expect(retried.activeClientMessageId).not.toBe(original);
    expect(retried.activeMessageId).toBe("retry-message");
    await act(async () => { accept("old"); await sending; });
    const after = useAppStore.getState().streams["session-1"];
    expect(after.activeMessageId).toBe("retry-message");
    expect(after.rowIdentities?.byMessageId["retry-message"]).toBe(retried.activeClientMessageId);
  });

});
