import { describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";
import { bridgeWithInvoke } from "./desktop-client.test-support";

import { createDesktopTalosClient } from "./desktop-client";

describe("createDesktopTalosClient session patch", () => {
  it("forwards pinned patches through sessions.patch", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
      calls.push({ method, params });
      return Promise.resolve({ session: { id: "session-1", pinned: true } } as T);
    });
    const client = createDesktopTalosClient(bridge);

    await client.sessions.patch({
      sessionId: "session-1",
      conf: null,
      currentDirectory: null,
      pinned: true,
    });

    expect(calls).toEqual([
      {
        method: "session/patch",
        params: {
          sessionId: "session-1",
          conf: null,
          currentDirectory: null,
          pinned: true,
        },
      },
    ]);
  });

  it("preserves resetPermissionMode in sessions.patch and boundAgentId/providerKind filters in sessions.list", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
      calls.push({ method, params });
      return Promise.resolve(
        (method === "session/list"
          ? { sessions: [] }
          : { session: { id: "session-1", pinned: false } }) as T,
      );
    });
    const client = createDesktopTalosClient(bridge);

    await client.sessions.patch({
      sessionId: "session-1",
      conf: null,
      currentDirectory: null,
      resetPermissionMode: true,
    });
    await client.sessions.list({
      boundAgentId: "reviewer",
      providerKind: "kernel",
      projectId: null,
      limit: 20,
      offset: 0,
    });

    expect(calls).toEqual([
      {
        method: "session/patch",
        params: {
          sessionId: "session-1",
          conf: null,
          currentDirectory: null,
          resetPermissionMode: true,
        },
      },
      {
        method: "session/list",
        params: {
          boundAgentId: "reviewer",
          providerKind: "kernel",
          projectId: null,
          limit: 20,
          offset: 0,
        },
      },
    ]);
  });
});
