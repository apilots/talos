import { describe, expect, it, vi } from "vitest";
import { AppProtocol } from "@talos/sdk-core";

import { FakeBridge } from "./app-server-controller.test-support";
import { DesktopAppServerController } from "./app-server-controller";

describe("DesktopAppServerController subscription recovery", () => {
  it.each(["unsubscribe", "lagged"])("keeps the renderer identity after restart for %s", async (action) => {
    vi.useFakeTimers();
    const bridges: FakeBridge[] = [];
    const terminated = vi.fn();
    const controller = new DesktopAppServerController({
      restartDelayMs: 10,
      onSubscriptionTerminated: terminated,
      bridgeFactory: () => {
        const bridge = new FakeBridge(`bridge-${bridges.length}`);
        bridges.push(bridge);
        return bridge;
      },
    });

    try {
      await controller.connect();
      const subscription = await controller.invoke<AppProtocol.SubscribeTimelineResponse>("event/subscribe", {
        sessionId: "session-1",
        turnId: null,
        sinceEventId: null,
        replayLimit: 50,
        closeWhenIdle: true,
        closeOnTerminal: true,
      });

      bridges[0]?.emitExit();
      await vi.advanceTimersByTimeAsync(10);
      if (action === "lagged") {
        const notification = { sessionId: "session-1", reason: "lagged", message: "Replay needed." } as const;
        bridges[1]?.emitSubscriptionTerminated({ ...notification, subscriptionId: "bridge-1-1" });
        expect(terminated.mock.calls).toEqual([[{ ...notification, subscriptionId: subscription.subscriptionId }]]);
        bridges[1]?.emitExit();
        await vi.advanceTimersByTimeAsync(10);
        expect(bridges[2]?.requests).toEqual([]);
        return;
      }
      await controller.invoke("event/unsubscribe", { subscriptionId: subscription.subscriptionId });

      expect(bridges[1]?.requests.at(-1)).toEqual({
        method: "event/unsubscribe",
        params: { subscriptionId: "bridge-1-1" },
      });
    } finally {
      vi.useRealTimers();
    }
  });
});
