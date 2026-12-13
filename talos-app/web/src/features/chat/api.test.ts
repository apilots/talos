import { afterEach, describe, expect, it, vi } from "vitest";

import {
  createInitialTurnRequest,
  getSessionHistory,
  retryTimelineTurn,
  startTimelineTurn,
  subscribeTimelineEvents,
  updateSessionPinned,
  updateSessionPermissionMode,
} from "./api";
import {
  resetTalosClientFactory,
  setTalosClientFactory,
  type TalosWebClient,
} from "@/shared/api/client";

describe("chat api initial turn request", () => {
  it("builds first-turn metadata with the selected permission mode", () => {
    const request = createInitialTurnRequest(
      "sess-1",
      "hello",
      {
        modelSelection: {
          modelRef: { provider: "bailian", id: "qwen-max" },
          reasoningEffort: null,
        },
        userPermissionMode: "askForApproval",
      },
    );

    expect(request).toMatchObject({
      sessionId: "sess-1",
      input: { content: [{ type: "text", text: "hello" }] },
      modelSelection: {
        modelRef: { provider: "bailian", id: "qwen-max" },
        reasoningEffort: null,
      },
      userPermissionMode: "askForApproval",
    });
  });

  it("keeps Skill mentions in text for backend resolution", () => {
    const request = createInitialTurnRequest(
      "sess-1",
      "use $docs",
    );

    expect(request.input).toEqual({ content: [{ type: "text", text: "use $docs" }] });
  });

  it("keeps ordered file ids as one structured input item", () => {
    const request = createInitialTurnRequest(
      "sess-1",
      "",
      { fileIds: ["file-2", "file-1"] },
    );

    expect(request.input).toEqual({
      content: [
        { type: "file", fileId: "file-2" },
        { type: "file", fileId: "file-1" },
      ],
    });
  });
});

describe("chat message api", () => {
  afterEach(() => {
    resetTalosClientFactory();
  });

  it("returns the accepted message id without opening another event stream", async () => {
    const onAcceptedMessageId = vi.fn();
    const start = vi.fn(() => Promise.resolve(({
      requestId: "req-1",
      messageId: "msg-accepted",
      sessionId: "sess-1",
      turnId: "turn-1",
      status: "accepted",
    })));
    setTalosClientFactory(() => ({
      turns: {
        start,
      },
    } as unknown as TalosWebClient));

    const messageId = await startTimelineTurn(
      {
        sessionId: "sess-1",
        input: { content: [{ type: "text", text: "hello" }] },
        modelSelection: null,
        userPermissionMode: null,
        projectId: null,
        currentDirectory: null,
        clientRequestId: null,
      },
      onAcceptedMessageId,
    );

    expect([messageId, onAcceptedMessageId.mock.calls]).toEqual([
      "msg-accepted",
      [["msg-accepted"]],
    ]);
  });

  it("returns the accepted retry message id without opening another event stream", async () => {
    const onAcceptedMessageId = vi.fn();
    const retry = vi.fn(() => Promise.resolve(({
      requestId: "req-1",
      messageId: "msg-retry",
      sessionId: "sess-1",
      turnId: "turn-1",
      status: "accepted",
    })));
    setTalosClientFactory(() => ({
      turns: {
        retry,
      },
    } as unknown as TalosWebClient));

    const messageId = await retryTimelineTurn(
      {
        sessionId: "sess-1",
        clientMessageId: "client-1",
        retryOfMessageId: "msg-old",
        input: { content: [{ type: "text", text: "hello" }] },
      },
      onAcceptedMessageId,
    );

    expect([messageId, onAcceptedMessageId.mock.calls]).toEqual([
      "msg-retry",
      [["msg-retry"]],
    ]);
  });
});
  it("requests a persistent session timeline subscription", async () => {
    const events = vi.fn().mockResolvedValue(undefined);
    const signal = new AbortController().signal;
    const onEvent = vi.fn();
    setTalosClientFactory(() => ({ turns: { events } }) as unknown as TalosWebClient);

    await subscribeTimelineEvents("sess-1", onEvent, signal, "event-4");

    expect(events).toHaveBeenCalledWith(
      "sess-1",
      "event-4",
      onEvent,
      signal,
      { persistent: true },
    );
  });

  it("resets permission without patching the session model", async () => {
    const patch = vi.fn().mockResolvedValue({ session: { id: "sess-1", effectiveMode: null } });
    setTalosClientFactory(() => ({ sessions: { patch } }) as unknown as TalosWebClient);
    await updateSessionPermissionMode("sess-1", null);
    expect(patch).toHaveBeenCalledWith({
      sessionId: "sess-1", conf: null, currentDirectory: null, resetPermissionMode: true,
    });
  });

  it("patches only the pinned state via sessions.patch", async () => {
    const patch = vi.fn(() => Promise.resolve({ session: { id: "sess-1", pinned: true } }));
    setTalosClientFactory(() => ({ sessions: { patch } }) as unknown as TalosWebClient);

    const updated = await updateSessionPinned("sess-1", true);

    expect(patch).toHaveBeenCalledWith({
      sessionId: "sess-1",
      conf: null,
      currentDirectory: null,
      pinned: true,
    });
    expect(updated).toEqual({ id: "sess-1", pinned: true });
  });

 it("returns the newest page without eagerly loading older history", async () => {
   const page = { data: [], nextCursor: "older-page", lastStableEventId: "ev_9" };
   const history = vi.fn().mockResolvedValueOnce(page).mockResolvedValue({ ...page, nextCursor: null });
   setTalosClientFactory(() => ({ sessions: { history } }) as unknown as TalosWebClient);
   expect(await getSessionHistory("sess-1")).toEqual(page);
   expect(history).toHaveBeenCalledExactlyOnceWith({ sessionId: "sess-1", cursor: null, limit: 20, sort: "desc" });
   resetTalosClientFactory();
 });
