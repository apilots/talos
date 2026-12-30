// @vitest-environment jsdom

import { getChatSessionMocks, resetChatSessionMocks } from "./useChatSession.test-support";
import { applyStreamEvent } from "../stream-events";
import { activeTurn, pendingUserAction, primaryOutcome, sessionHistory } from "../__tests__/streaming-fixtures";

import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-browser";

import { useChatSession } from "./useChatSession";
import { useAppStore } from "@/shared/store/app-store";

const mocks = getChatSessionMocks();

describe("useChatSession execution", () => {
  beforeEach(resetChatSessionMocks);

  it("ends thinking on the public handoff and accepts another message before Work returns", async () => {
    const outcome = (seq: number, data: AppProtocol.PrimaryTurnOutcomeNotice) =>
      applyStreamEvent("session-1", primaryOutcome(seq, data, "session-1"))!;
    useAppStore.getState().setStreamMeta("session-1", { isStreaming: true, activeTurnId: "turn-1" });
    const { result, rerender } = renderHook(() => useChatSession("session-1", 1));
    expect(result.current.blocks.at(-1)).toMatchObject({ variant: "thinking" });
    act(() => { mocks.turns = [outcome(1, {
      kind: "handoff", requestId: "request-1", agentIds: ["peer"], text: "Checking the logs.",
    })]; });
    rerender();
    expect(result.current.blocks[0]).toMatchObject({ kind: "timeline", items: [{ text: "Checking the logs." }] });
    expect(result.current.blocks.some(block => block.kind === "status")).toBe(false);
    expect(result.current.isStreaming).toBe(false);
    expect(result.current.activeTurnId).toBeUndefined();
    expect(result.current.messageQueue.canStart).toBe(true);
    mocks.send.mockResolvedValueOnce(undefined);
    await act(() => result.current.sendTurn(undefined, "Follow up"));
    expect(mocks.send).toHaveBeenCalledWith({ text: "Follow up", request: undefined });
    expect(mocks.messageQueueAdd).not.toHaveBeenCalled();
    act(() => useAppStore.getState().setStreamMeta("session-1", { isStreaming: true }));
    rerender();
    await act(() => result.current.stopResponse());
    expect(mocks.stopResponse).not.toHaveBeenCalled();

    act(() => useAppStore.getState().setStreamMeta("session-1", { isStreaming: false }));
    mocks.activeTurn = { state: "running", identity: { sessionId: "session-1", turnId: "recovered" } };
    rerender();
    await act(() => result.current.stopResponse());
    expect(mocks.stopResponse).toHaveBeenLastCalledWith("recovered");
    mocks.stopError = { turnId: "recovered", error: { code: "internalError", message: "Stop failed", localization: null } };
    rerender();
    expect(result.current.streamError).toBe("Stop failed");

    // A recovered snapshot may still point to the completed handoff turn.
    mocks.activeTurn = { state: "running", identity: { sessionId: "session-1", turnId: "turn-1" } };
    rerender();
    expect(result.current.activeTurnId).toBeUndefined();
    await act(() => result.current.stopResponse());
    expect(mocks.stopResponse).toHaveBeenCalledOnce();
    expect(result.current.streamError).toBeUndefined();
    expect(result.current.isStreaming).toBe(false);
    act(() => {
      useAppStore.getState().setPendingInput("session-1", { phase: "local", clientMessageId: "pending", text: "One more question", fileIds: [] });
      useAppStore.getState().setStreamMeta("session-1", { isStreaming: true, connectionState: "awaiting" });
      mocks.turns = [...mocks.turns, outcome(2, { kind: "reply", requestId: "request-1", agentIds: [], text: "Done" })];
    });
    rerender();
    expect(result.current.isStreaming).toBe(true);
    expect(result.current.messageQueue.canStart).toBe(false);
    expect(result.current.blocks.at(-2)).toMatchObject({ kind: "timeline", items: [{ text: "Done" }] });
    expect(result.current.blocks.at(-1)).toMatchObject({ variant: "thinking" });
  });

  it("settles a restored return without an initial message when history beats the terminal event", () => {
    const sessionId = "session-1";
    const store = useAppStore.getState();
    store.setStreamMeta(sessionId, { activeTurnId: "return", isStreaming: true, connectionState: "cancelling" });
    const turn = sessionHistory([]).data[0];
    mocks.turns = [turn];
    const { result, rerender } = renderHook(() => useChatSession(sessionId, 1));
    expect(result.current.isCancelling).toBe(true);
    mocks.turns = [{ ...turn, identity: { sessionId, turnId: "return" } }];
    rerender();
    expect(result.current.isStreaming).toBe(false);
    expect(result.current.messageQueue.canStart).toBe(true);
    expect(result.current.activeTurnId).toBeUndefined();
  });

  it("keeps the composer and queue aligned with fresh waiting and cancelling turns", async () => {
    const sessionId = "session-1";
    const identity = { sessionId, turnId: "remote" };
    mocks.activeTurn = activeTurn({ identity, state: "waitingForInput", lastEventSeq: 8 });
    const { result, rerender } = renderHook(() => useChatSession(sessionId, 1, "steer"));
    expect(result.current.isStreaming).toBe(true);
    expect(result.current.messageQueue).toMatchObject({ canStart: false, canSteer: false });
    expect(result.current.blocks).toEqual([]);
    mocks.activeTurn = activeTurn({ identity, state: "cancelling", lastEventSeq: 9 });
    rerender();
    expect(result.current.isCancelling).toBe(true);
    expect(result.current.blocks.at(-1)).toMatchObject({ variant: "cancelling" });
    await act(() => result.current.stopResponse());
    expect(mocks.stopResponse).not.toHaveBeenCalled();
    await act(() => result.current.sendTurn(undefined, "Next"));
    expect(mocks.messageQueueAdd).toHaveBeenCalledOnce();
    expect(mocks.submitTurnInput).not.toHaveBeenCalled();
    act(() => useAppStore.getState().setStreamMeta(sessionId, { lastEventSeq: 10, isStreaming: false }));
    expect(result.current.isStreaming).toBe(false);
    expect(result.current.messageQueue.canStart).toBe(true);

    act(() => useAppStore.getState().setStreamMeta(sessionId, { connectionState: "cancelling" }));
    expect(result.current.isCancelling).toBe(true);
    await act(() => result.current.sendTurn(undefined, "Still stopping"));
    expect(mocks.messageQueueAdd).toHaveBeenCalledTimes(2);
    expect(mocks.send).not.toHaveBeenCalled();
    act(() => useAppStore.getState().setStreamMeta(sessionId, { connectionState: "idle" }));

    // A failed stop can leave a local ID behind. A fresh read at the same sequence can restore it.
    act(() => useAppStore.getState().setStreamMeta(sessionId, { activeTurnId: identity.turnId }));
    mocks.activeTurn = activeTurn({ identity, lastEventSeq: 10 });
    rerender();
    expect(result.current.activeTurnId).toBe(identity.turnId);
    await act(() => result.current.stopResponse());
    expect(mocks.stopResponse).toHaveBeenCalledWith(identity.turnId);
  });

  it("queues while a submitted user action is resuming and restores steering when cleared", async () => {
    const sessionId = "session-1";
    const store = useAppStore.getState();
    store.setStreamMeta(sessionId, { activeTurnId: "live", isStreaming: true });
    store.setPendingUserAction(sessionId, pendingUserAction({ state: "resuming" }));
    const { result } = renderHook(() => useChatSession(sessionId, 1, "steer"));
    expect(result.current.messageQueue.canSteer).toBe(false);
    await act(() => result.current.sendTurn(undefined, "Next"));
    expect(mocks.messageQueueAdd).toHaveBeenCalledOnce();
    expect(mocks.submitTurnInput).not.toHaveBeenCalled();
    act(() => store.setPendingUserAction(sessionId, undefined));
    expect(result.current.messageQueue.canSteer).toBe(true);
  });
});
