import { createHttpClient } from "./http-client.fixture";
import { describe, expect, it, vi } from "vitest";


describe("TalosClient memory API", () => {
  it("lists entries with optional filters, a cursor and cancellation", async () => {
    const page = { data: [], nextCursor: null };
    const request = vi.fn().mockResolvedValue(page);
    const client = createHttpClient(request);
    const { signal } = new AbortController();

    await expect(client.memory.listEntries()).resolves.toEqual(page);
    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/memory/entries");
    await client.memory.listEntries({
      kinds: ["fact", "task"], importance: "high", cursor: "1:mem", limit: 5, sinceAt: 1, untilAt: 2,
    }, { signal });
    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/memory/entries?kinds=fact%2Ctask&importance=high&cursor=1%3Amem&limit=5&sinceAt=1&untilAt=2",
      { signal },
    );
  });

  it("serializes memory search filters on the request URL", async () => {
    const request = vi.fn().mockResolvedValue({ data: [] });
    const client = createHttpClient(request);

    await client.memory.search({
      query: "hello",
      limit: 5,
      kinds: ["fact", "decision"],
      sinceAt: 1,
      untilAt: 2,
    });

    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/memory/search?query=hello&limit=5&kinds=fact%2Cdecision&sinceAt=1&untilAt=2",
    );
  });

  it("forwards abort signals to memory search requests", async () => {
    const request = vi.fn().mockResolvedValue({ data: [] });
    const client = createHttpClient(request);
    const controller = new AbortController();

    await client.memory.search({ query: "hello" }, { signal: controller.signal });

    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/memory/search?query=hello",
      { signal: controller.signal },
    );
  });

  it("gets a memory entry by stable id", async () => {
    const request = vi.fn().mockResolvedValue({ memory: { memoryId: "mem-1" } });
    const client = createHttpClient(request);

    await client.memory.getEntry({ memoryId: "mem-1" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/memory/entries/mem-1");
  });
});
