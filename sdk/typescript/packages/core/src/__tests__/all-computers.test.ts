import { describe, expect, it, vi } from "vitest";
import {
  aggregateAllComputersPage,
  compareAllComputersSortKey,
  decodeAllComputersCursor,
  encodeAllComputersCursor,
  type AllComputersSortKey,
  type ComputerDescriptor,
} from "../index";

interface TestResource {
  id: string;
  updatedAt: number;
  label: string;
}

function collectSortKeys(
  datasets: Record<string, TestResource[]>,
  computerId: string,
): Array<{ sortKey: AllComputersSortKey; item: TestResource }> {
  return (datasets[computerId] ?? []).map((item) => ({
    sortKey: {
      timestamp: item.updatedAt,
      computerId,
      resourceId: item.id,
    },
    item,
  }));
}

describe("All Computers global sort key & cursor", () => {
  it("orders by timestamp DESC, then computerId ASC, then resourceId ASC", () => {
    const keys: AllComputersSortKey[] = [
      { timestamp: 100, computerId: "comp-b", resourceId: "res-2" },
      { timestamp: 200, computerId: "comp-c", resourceId: "res-1" },
      { timestamp: 100, computerId: "comp-a", resourceId: "res-2" },
      { timestamp: 100, computerId: "comp-a", resourceId: "res-1" },
      { timestamp: 200, computerId: "comp-a", resourceId: "res-9" },
    ];

    const sorted = [...keys].sort(compareAllComputersSortKey);
    expect(sorted).toEqual([
      { timestamp: 200, computerId: "comp-a", resourceId: "res-9" },
      { timestamp: 200, computerId: "comp-c", resourceId: "res-1" },
      { timestamp: 100, computerId: "comp-a", resourceId: "res-1" },
      { timestamp: 100, computerId: "comp-a", resourceId: "res-2" },
      { timestamp: 100, computerId: "comp-b", resourceId: "res-2" },
    ]);
    expect(compareAllComputersSortKey(keys[0], keys[0])).toBe(0);
  });

  it("round-trips cursors cleanly with URL-safe base64 and Unicode IDs", () => {
    const key: AllComputersSortKey = {
      timestamp: 1734820000123,
      computerId: "comp-α/1+2",
      resourceId: "agent-🚀",
    };
    const encoded = encodeAllComputersCursor(key);
    expect(encoded).toMatch(/^[A-Za-z0-9_-]+$/);
    expect(decodeAllComputersCursor(encoded)).toEqual(key);

    const epochZero: AllComputersSortKey = {
      timestamp: 0,
      computerId: "comp-0",
      resourceId: "res-0",
    };
    expect(decodeAllComputersCursor(encodeAllComputersCursor(epochZero))).toEqual(epochZero);
  });

  it("rejects malformed and invalid cursors with clear errors", () => {
    const toBase64Url = (value: string) =>
      Buffer.from(value, "utf8")
        .toString("base64")
        .replace(/\+/g, "-")
        .replace(/\//g, "_")
        .replace(/=+$/g, "");

    expect(() => decodeAllComputersCursor("")).toThrow(/cursor/i);
    expect(() => decodeAllComputersCursor("not valid base64!")).toThrow(/cursor/i);
    expect(() => decodeAllComputersCursor("A")).toThrow(/cursor/i);
    expect(() => decodeAllComputersCursor(toBase64Url("{bad json"))).toThrow(/cursor/i);
    expect(() => decodeAllComputersCursor(toBase64Url("[]"))).toThrow(/cursor/i);
    expect(() =>
      decodeAllComputersCursor(toBase64Url(JSON.stringify({ timestamp: "123", computerId: "c1", resourceId: "r1" }))),
    ).toThrow(/cursor/i);
    expect(() =>
      decodeAllComputersCursor(toBase64Url(JSON.stringify({ timestamp: 100, computerId: "", resourceId: "r1" }))),
    ).toThrow(/cursor/i);
    expect(() =>
      decodeAllComputersCursor(toBase64Url(JSON.stringify({ timestamp: 100, computerId: "c1" }))),
    ).toThrow(/cursor/i);
    expect(() =>
      encodeAllComputersCursor({ timestamp: Number.NaN, computerId: "c1", resourceId: "r1" }),
    ).toThrow(/sort key/i);
  });
});

describe("aggregateAllComputersPage", () => {
  const computers: ComputerDescriptor[] = [
    { nodeId: "comp-b", displayName: "Beta", available: true },
    { nodeId: "comp-a", displayName: "Alpha", available: true },
    { nodeId: "comp-c", displayName: "Gamma", available: true },
  ];

  // 11 items interleaved across 3 Computers, including timestamp ties across and within Computers.
  const datasets: Record<string, TestResource[]> = {
    "comp-a": [
      { id: "a1", updatedAt: 500, label: "A-500" },
      { id: "a2", updatedAt: 300, label: "A-300-2" },
      { id: "a0", updatedAt: 300, label: "A-300-0" },
      { id: "a3", updatedAt: 100, label: "A-100" },
    ],
    "comp-b": [
      { id: "b1", updatedAt: 600, label: "B-600" },
      { id: "b2", updatedAt: 300, label: "B-300" },
      { id: "b3", updatedAt: 250, label: "B-250" },
      { id: "b4", updatedAt: 50, label: "B-050" },
    ],
    "comp-c": [
      { id: "c1", updatedAt: 450, label: "C-450" },
      { id: "c2", updatedAt: 300, label: "C-300" },
      { id: "c3", updatedAt: 200, label: "C-200" },
    ],
  };

  it("paginates across 3 Computers with interleaved timestamps and ties with zero dropped or duplicated items", async () => {
    const fetchComputerPage = vi.fn((computer: ComputerDescriptor, options: { limit: number; after?: AllComputersSortKey }) => {
      const entries = collectSortKeys(datasets, computer.nodeId)
        .sort((a, b) => compareAllComputersSortKey(a.sortKey, b.sortKey))
        .filter((entry) => !options.after || compareAllComputersSortKey(entry.sortKey, options.after) > 0)
        .slice(0, options.limit);
      return Promise.resolve(entries.map((entry) => entry.item));
    });

    const emittedIds: string[] = [];
    const emittedKeys: AllComputersSortKey[] = [];
    let cursor: string | undefined;
    let pageCount = 0;

    do {
      const page = await aggregateAllComputersPage({
        computers,
        limit: 3,
        cursor,
        fetchComputerPage,
        sortKeyOf: (item, computer) => ({
          timestamp: item.updatedAt,
          computerId: computer.nodeId,
          resourceId: item.id,
        }),
      });
      pageCount += 1;
      expect(page.unavailableComputers).toEqual([]);
      for (const entry of page.items) {
        emittedIds.push(`${entry.computerId}:${entry.item.id}`);
        emittedKeys.push({
          timestamp: entry.item.updatedAt,
          computerId: entry.computerId,
          resourceId: entry.item.id,
        });
      }
      cursor = page.nextCursor;
    } while (cursor !== undefined);

    // 11 items with page size 3 -> 4 pages (3, 3, 3, 2).
    expect(pageCount).toBe(4);
    expect(fetchComputerPage).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({ limit: 4 }),
    );
    expect(emittedIds).toEqual([
      "comp-b:b1", // 600
      "comp-a:a1", // 500
      "comp-c:c1", // 450
      "comp-a:a0", // 300, comp-a, a0
      "comp-a:a2", // 300, comp-a, a2
      "comp-b:b2", // 300, comp-b, b2
      "comp-c:c2", // 300, comp-c, c2
      "comp-b:b3", // 250
      "comp-c:c3", // 200
      "comp-a:a3", // 100
      "comp-b:b4", // 50
    ]);
    expect(new Set(emittedIds).size).toBe(11);
    for (let i = 1; i < emittedKeys.length; i += 1) {
      expect(compareAllComputersSortKey(emittedKeys[i - 1], emittedKeys[i])).toBeLessThan(0);
    }
  });

  it("enforces global boundary filtering client-side even when a backend returns unsorted or pre-cursor items", async () => {
    const unorderedFetch = vi.fn((computer: ComputerDescriptor) => {
      // Simulates a backend ignoring `after` and returning unsorted items.
      return Promise.resolve([...(datasets[computer.nodeId] ?? [])].reverse());
    });

    const collected: string[] = [];
    let cursor: string | undefined;
    do {
      const page = await aggregateAllComputersPage({
        computers,
        limit: 4,
        cursor,
        fetchComputerPage: unorderedFetch,
        sortKeyOf: (item, computer) => ({
          timestamp: item.updatedAt,
          computerId: computer.nodeId,
          resourceId: item.id,
        }),
      });
      collected.push(...page.items.map((entry) => `${entry.computerId}:${entry.item.id}`));
      cursor = page.nextCursor;
    } while (cursor !== undefined);

    expect(collected).toEqual([
      "comp-b:b1",
      "comp-a:a1",
      "comp-c:c1",
      "comp-a:a0",
      "comp-a:a2",
      "comp-b:b2",
      "comp-c:c2",
      "comp-b:b3",
      "comp-c:c3",
      "comp-a:a3",
      "comp-b:b4",
    ]);
  });
});
