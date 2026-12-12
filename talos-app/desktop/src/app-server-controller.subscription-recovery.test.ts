import { describe, expect, it, vi } from "vitest";
import { AppProtocol } from "@talos/sdk-core";

import { FakeBridge } from "./app-server-controller.test-support";
import { DesktopAppServerController } from "./app-server-controller";

describe("DesktopAppServerController subscription recovery", () => {
  it("maps renderer unsubscribe requests to the replayed subscription id", async () => {
    vi.useFakeTimers();
    const bridges: FakeBridge[] = [];
    const controller = new DesktopAppServerController({
      restartDelayMs: 10,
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
