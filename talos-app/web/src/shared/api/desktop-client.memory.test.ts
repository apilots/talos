import { describe, expect, it } from "vitest";
import { bindComputerTarget } from "./computer-target";
import { bridgeWithInvoke, bridgeWithResponses } from "./desktop-client.test-support";

import { createDesktopTalosClient } from "./desktop-client";

describe("desktop client memory transport", () => {
  it("sends entry filters and cursor to the selected Computer", async () => {
    const page = { data: [], nextCursor: null };
    const bridge = bridgeWithInvoke(<T>(method: string, params?: unknown) => {
      expect(method).toBe("memory/entry/list");
      expect(params).toEqual({ nodeId: "node-1", cursor: "next", importance: "high" });
      return Promise.resolve(page as T);
    });
    const client = bindComputerTarget(createDesktopTalosClient(bridge), "node-1");
    await expect(client.memory.listEntries({ cursor: "next", importance: "high" })).resolves.toEqual(page);
  });

  it("keeps memory search and get response envelopes aligned with the HTTP client", async () => {
    const bridge = bridgeWithResponses({
      "memory/search": {
        data: [
          {
            memoryId: "mem-1",
            title: "Updated memory",
            preview: "Updated memory",
            kind: "fact",
            importance: "normal",
            occurredAt: 1,
            rank: 1,
            source: {
              date: "2026-06-24",
              sessionId: null,
              fromSeq: null,
              untilSeq: null,
            },
          },
        ],
      },
      "memory/get": {
        memory: {
          memoryId: "mem-1",
          title: "Updated memory",
          body: "Complete updated memory",
          kind: "fact",
          importance: "normal",
          occurredAt: 1,
          source: {
            date: "2026-06-24",
            sessionId: null,
            fromSeq: null,
            untilSeq: null,
          },
        },
      },
    });
    const client = createDesktopTalosClient(bridge);

    await expect(client.memory.search({
      query: "Updated",
      limit: 5,
      sinceAt: 1,
      untilAt: 2,
    })).resolves.toMatchObject({ data: [{ source: { date: "2026-06-24" } }] });
    await expect(client.memory.getEntry({ memoryId: "mem-1" })).resolves.toMatchObject({
      memory: { memoryId: "mem-1", body: "Complete updated memory" },
    });
  });
});
