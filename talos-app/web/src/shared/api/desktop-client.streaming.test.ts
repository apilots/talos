import { describe, expect, it, vi } from "vitest";
import { TalosStreamTerminatedError } from "@talos/sdk-core";
import type { AppProtocol } from "@talos/sdk-core";
import type { DesktopRendererBridge } from "@talos/sdk-app-server/desktop";

import { createDesktopTalosClient } from "./desktop-client";

describe("createDesktopTalosClient streaming", () => {
  it("isolates concurrent readers of the same Session before and after acknowledgement", async () => {
    const timelines = new Set<(event: AppProtocol.TimelineEvent, id: string) => void>();
    const automations = new Set<(notice: AppProtocol.SubscribedAutomationChanged) => void>();
    const queues = new Set<(notice: AppProtocol.SubscribedMessageQueueChanged) => void>();
    const active = new Set<(notice: AppProtocol.SubscribedActiveTurnChanged) => void>();
    const ended = new Set<(notice: AppProtocol.SubscriptionTerminatedNotification) => void>();
    const unsubscribed: string[] = [];
    let next = 0;
    const bridge: DesktopRendererBridge = {
      invoke: <T,>(method: AppProtocol.ClientMethod, params: unknown) => {
        if (method === "event/unsubscribe") unsubscribed.push((params as AppProtocol.EventUnsubscribeRequest).subscriptionId);
        return Promise.resolve({ status: "success", data: { subscriptionId: "sub-" + (++next) } as T });
      },
      onEvent: handler => { timelines.add(handler); return () => timelines.delete(handler); },
      onActiveTurnChanged: handler => { active.add(handler); return () => active.delete(handler); },
      onMessageQueueChanged: handler => { queues.add(handler); return () => queues.delete(handler); },
      onAutomationChanged: handler => { automations.add(handler); return () => automations.delete(handler); },
      onSubscriptionTerminated: handler => { ended.add(handler); return () => ended.delete(handler); },
    };
    const client = createDesktopTalosClient(bridge);
    const open = () => {
      const abort = new AbortController();
      const seen: string[] = [];
      const done = client.turns.events("same", undefined, e => seen.push(e.eventId), abort.signal, {
        onActiveTurnChanged: () => seen.push("active"), onMessageQueueChanged: () => seen.push("queue"),
        onAutomationChanged: () => seen.push("automation"),
      });
      return { abort, seen, done };
    };
    const a = open();
    const b = open();
    const emit = (subscriptionId: string) => {
      const notice = { sessionId: "same", subscriptionId };
      for (const handler of timelines) handler({ eventId: "event-" + subscriptionId, eventSeq: 1, persistedAt: 1,
        event: { type: "agent", data: { identity: { sessionId: "same", turnId: "turn" }, sequence: 1, occurredAt: 1, payload: { type: "turnStarted", data: {} } } } }, subscriptionId);
      for (const handler of active) handler({ ...notice, state: { activeTurn: null, latestEventId: null } });
      for (const handler of queues) handler({ ...notice, revision: 1 });
      for (const handler of automations) handler(notice);
    };
    emit("sub-1");
    await vi.waitFor(() => expect(a.seen).toEqual(["event-sub-1", "active", "queue", "automation"]));
    expect(b.seen).toEqual([]);
    a.abort.abort();
    await a.done;
    emit("sub-1");
    emit("sub-2");
    expect(a.seen).toHaveLength(4);
    expect(b.seen).toEqual(["event-sub-2", "active", "queue", "automation"]);
    for (const handler of ended) handler({ subscriptionId: "sub-2", sessionId: "same", reason: "completed", message: "Done" });
    await b.done;
    expect(unsubscribed).toEqual(["sub-1", "sub-2"]);
    for (const handlers of [timelines, active, queues, automations, ended]) expect(handlers.size).toBe(0);
  });

  it.each(["callback", "change", "lagged", "interrupted"] as const)("rejects a subscription for %s without losing the failure", async (failure) => {
    let eventHandler: ((event: AppProtocol.TimelineEvent, id: string) => void) | undefined;
    let terminatedHandler: ((event: AppProtocol.SubscriptionTerminatedNotification) => void) | undefined;
    let changeHandler: ((event: AppProtocol.SubscribedActiveTurnChanged) => void) | undefined;
    const cleanup = vi.fn();
    const invoke = vi.fn();
    const bridge: DesktopRendererBridge = {
      invoke:  <T,>(...args: Parameters<DesktopRendererBridge["invoke"]>) => {
        invoke(...args);
        return Promise.resolve({ status: "success", data: { subscriptionId: "sub-1" } as T });
      },
      onActiveTurnChanged: (handler) => { changeHandler = handler; return cleanup; },
      onEvent: (handler) => { eventHandler = handler; return cleanup; },
      onSubscriptionTerminated: (handler) => { terminatedHandler = handler; return cleanup; },
    };
    const callbackError = new Error("Invalid terminal event.");
    const callback = () => { throw callbackError; };
    const operation = createDesktopTalosClient(bridge).turns.events("session-1", undefined, callback, undefined, {
      onActiveTurnChanged: callback,
    });
    const assertion = failure === "callback" || failure === "change"
      ? expect(operation).rejects.toBe(callbackError)
      : expect(operation).rejects.toBeInstanceOf(TalosStreamTerminatedError);
    terminatedHandler?.({ subscriptionId: "other", sessionId: "session-1", reason: "completed", message: "Previous subscription." });
    if (failure === "change") {
      changeHandler?.({ subscriptionId: "sub-1", sessionId: "session-1", state: { activeTurn: null, latestEventId: null } });
      terminatedHandler?.({ subscriptionId: "sub-1", sessionId: "session-1", reason: "completed", message: "Completed." });
    } else if (failure === "callback") {
      eventHandler?.({ eventId: "ev_1", eventSeq: 1, persistedAt: 1, event: { type: "agent", data: { identity: { sessionId: "session-1", turnId: "turn-1" }, sequence: 1, occurredAt: 1, payload: { type: "turnStarted", data: {} } } } }, "sub-1");
      terminatedHandler?.({ subscriptionId: "sub-1", sessionId: "session-1", reason: "completed", message: "Completed." });
    } else {
      terminatedHandler?.({ subscriptionId: "sub-1", sessionId: "session-1", reason: failure, message: "Replay is required." });
    }
    await assertion;
    expect(cleanup).toHaveBeenCalledTimes(3);
    expect(invoke.mock.calls).toContainEqual(["event/unsubscribe", { subscriptionId: "sub-1" }, { actorCredentials: null }]);
  });

  it.each([
    {
      name: "keeps a selected Turn open after its terminal event on request",
      options: { turnId: "turn-1", closeOnTerminal: false },
      closeWhenIdle: true,
      closeOnTerminal: false,
    },
    {
      name: "closes the default session event subscription when idle or terminal",
      options: undefined,
      closeWhenIdle: true,
      closeOnTerminal: true,
    },
    {
      name: "keeps an explicitly persistent session event subscription open across turns",
      options: { persistent: true },
      closeWhenIdle: false,
      closeOnTerminal: false,
    },
  ])("$name", async ({ options, closeWhenIdle, closeOnTerminal }) => {
    let subscribeParams: AppProtocol.SubscribeTimelineRequest | undefined;
    const controller = new AbortController();
    const bridge: DesktopRendererBridge = {
      invoke:  function <T>(method: AppProtocol.ClientMethod, params: unknown): Promise<AppProtocol.ApiResponse<T>> {
        if (method === "event/subscribe") {
          subscribeParams = params as AppProtocol.SubscribeTimelineRequest;
          queueMicrotask(() => controller.abort());
          return Promise.resolve({ status: "success", data: { subscriptionId: "sub-session" } as T });
        }
        if (method === "event/unsubscribe") {
          return Promise.resolve({ status: "success", data: { unsubscribed: true } as T });
        }
        return Promise.reject(new Error(`unexpected method: ${method}`));
      },
      onEvent: () => () => undefined,
      onSubscriptionTerminated: () => () => undefined,
    };
    const client = createDesktopTalosClient(bridge);

    await client.turns.events(
      "session-1",
      undefined,
      () => undefined,
      controller.signal,
      options,
    );

    expect(subscribeParams).toMatchObject({
      sessionId: "session-1",
      turnId: options?.turnId ?? null,
      closeWhenIdle,
      closeOnTerminal,
    });
  });
});
