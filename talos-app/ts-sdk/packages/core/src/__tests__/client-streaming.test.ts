import { describe, expect, it, vi } from "vitest";

import { TalosClient, TalosStreamTerminatedError } from "../client";
import type { HttpAdapter, StreamAdapter } from "../adapters";
import type { AgentEvent, StartTurnRequest, TimelineEvent } from "../types";

describe("TalosClient streaming", () => {
  it("uses ack plus events for streaming messages", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({
        requestId: "req-1",
        messageId: "msg-1",
        sessionId: "session-1",
        turnId: "turn-1",
        status: "accepted",
      });
    const http: HttpAdapter = { request: request as HttpAdapter["request"] };
    const stream = vi.fn<import("../adapters").StreamAdapter["stream"]>().mockImplementation((_url, _options, onMessage) => {
      onMessage(JSON.stringify(timelineEvent({
        identity: { sessionId: "session-1", turnId: "turn-1" },
        sequence: 1,
        payload: {
          type: "turnCompleted",
          data: { stopReason: "endTurn" },
        },
        occurredAt: 1,
      })));
     return Promise.resolve(); });
    const streamAdapter: StreamAdapter = { stream };
    const client = new TalosClient(http, streamAdapter, "http://localhost:8080");
    const startRequest: StartTurnRequest = {
      providerKind: "kernel",
      sessionId: "session-1",
      input: { content: [{ type: "text", text: "hello" }] },
      modelSelection: null,
      userPermissionMode: null,
      projectId: null,
      currentDirectory: null,
      clientRequestId: null,
    };

    await client.turns.startEvents(
      startRequest,
      () => undefined,
    );

    expect(http.request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/turns/start",
      expect.objectContaining({
        method: "POST",
      }),
    );
    const [, startOptions] = request.mock.calls[0];
    expect(JSON.parse((typeof startOptions?.body === "string" ? startOptions.body : ""))).toEqual({
      ...startRequest,
      clientRequestId: expect.any(String) as unknown,
    });
    expect(stream).toHaveBeenCalledWith(
      "http://localhost:8080/v1/sessions/session-1/events?turn_id=turn-1&close_when_idle=false",
      expect.objectContaining({
        method: "GET",
      }),
      expect.any(Function),
    );
  });

  it("filters timeline events by turn id in the SDK helper", async () => {
    const http: HttpAdapter = {
      request: vi.fn(),
    };
    const onEvent = vi.fn();
    const stream = vi.fn<import("../adapters").StreamAdapter["stream"]>().mockImplementation((_url, options, onMessage) => {
      onMessage(JSON.stringify(timelineEvent({
        identity: { sessionId: "session-1", turnId: "turn-other" },
        sequence: 1,
        payload: {
          type: "turnStarted",
          data: {},
        },
        occurredAt: 1,
      })));
      onMessage(JSON.stringify(timelineEvent({
        identity: { sessionId: "session-1", turnId: "turn-1" },
        sequence: 2,
        payload: {
          type: "turnCompleted",
          data: { stopReason: "endTurn" },
        },
        occurredAt: 2,
      })));
      expect(options.signal?.aborted).toBe(true);
     return Promise.resolve(); });
    const streamAdapter: StreamAdapter = { stream };
    const client = new TalosClient(http, streamAdapter, "http://localhost:8080");

    await client.turns.eventsForTurn("session-1", "turn-1", onEvent);

    expect(onEvent).toHaveBeenCalledTimes(1);
    expect(onEvent).toHaveBeenCalledWith(expect.objectContaining({
      eventId: "ev_00000000000000000002",
      event: { type: "agent", data: expect.objectContaining({
        identity: { sessionId: "session-1", turnId: "turn-1" },
        payload: { type: "turnCompleted", data: { stopReason: "endTurn" } },
      }) as unknown },
    }));
  });

  it("propagates a finite Turn observation interruption without claiming completion", async () => {
    const http: HttpAdapter = { request: vi.fn() };
    const stream = vi.fn<StreamAdapter["stream"]>().mockImplementation((url, _options, onMessage) => Promise.resolve().then(() => {
      const params = new URL(url).searchParams;
      expect(params.get("turn_id")).toBe("turn-1");
      expect(params.has("close_when_idle")).toBe(false);
      onMessage(JSON.stringify({
        reason: "interrupted",
        message: "Execution cleanup remains unconfirmed.",
        error: { code: "runCleanupUnconfirmed", message: "Execution cleanup remains unconfirmed." },
      }), "subscription/terminated");
    }));
    const client = new TalosClient(http, { stream }, "http://localhost:8080");

    await expect(client.turns.eventsForTurn("session-1", "turn-1", vi.fn()))
      .rejects.toMatchObject({
        name: TalosStreamTerminatedError.name,
        error: { code: "runCleanupUnconfirmed" },
      });
  });

  it.each([false, true])("forwards closeOnTerminal=%s independently of idle closure", async (closeOnTerminal) => {
    const stream = vi.fn<StreamAdapter["stream"]>().mockResolvedValue(undefined);
    const client = new TalosClient({ request: vi.fn() }, { stream }, "http://localhost:8080");
    await client.turns.events("session-1", undefined, vi.fn(), undefined, {
      turnId: "turn-1", persistent: true, closeOnTerminal,
    });
    const url = new URL(stream.mock.calls[0]?.[0] ?? "");
    expect(url.searchParams.get("close_when_idle")).toBe("false");
    expect(url.searchParams.get("close_on_terminal")).toBe(String(closeOnTerminal));
    expect(url.searchParams.get("turn_id")).toBe("turn-1");
  });

  it("keeps timeline streams persistent only when explicitly requested", async () => {
    const http: HttpAdapter = { request: vi.fn() };
    const stream = vi.fn().mockResolvedValue(undefined);
    const client = new TalosClient(http, { stream }, "http://localhost:8080");

    await client.turns.events("session-1", undefined, vi.fn(), undefined, { persistent: true });

    expect(stream.mock.calls[0]?.[0]).toBe(
      "http://localhost:8080/v1/sessions/session-1/events?close_when_idle=false",
    );
  });
});

function timelineEvent(event: AgentEvent): TimelineEvent {
  return {
    eventId: `ev_${String(event.sequence).padStart(20, "0")}`,
    eventSeq: event.sequence,
    persistedAt: event.occurredAt,
    event: { type: "agent", data: event },
  };
}
