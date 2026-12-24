import { describe, expect, it, vi } from "vitest";
import {
  aggregateAllComputersPage,
  AppProtocol,
  compareAllComputersSortKey,
  formatAgentQualifiedName,
  parseAgentQualifiedName,
  TalosApiError,
  TalosHttpError,
  type AllComputersSortKey,
  type ComputerDescriptor,
} from "../index";

interface TestResource {
  id: string;
  updatedAt: number;
  label: string;
}

const datasets: Record<string, TestResource[]> = {
  "comp-a": [
    { id: "a1", updatedAt: 500, label: "A1" },
    { id: "a2", updatedAt: 300, label: "A2" },
    { id: "a0", updatedAt: 300, label: "A0" },
    { id: "a3", updatedAt: 100, label: "A3" },
  ],
  "comp-b": [
    { id: "b1", updatedAt: 600, label: "B1" },
    { id: "b2", updatedAt: 300, label: "B2" },
    { id: "b3", updatedAt: 250, label: "B3" },
    { id: "b4", updatedAt: 50, label: "B4" },
  ],
  "comp-c": [
    { id: "c1", updatedAt: 400, label: "C1" },
    { id: "c2", updatedAt: 300, label: "C2" },
    { id: "c3", updatedAt: 200, label: "C3" },
  ],
};

function collectSortKeys(
  source: Record<string, TestResource[]>,
  computerId: string,
): Array<{ sortKey: AllComputersSortKey; item: TestResource }> {
  return (source[computerId] ?? []).map((item) => ({
    sortKey: {
      timestamp: item.updatedAt,
      computerId,
      resourceId: item.id,
    },
    item,
  }));
}

describe("All Computers resilience & boundaries", () => {
  it("does not emit nextCursor when total remaining items equal page size", async () => {
    const page = await aggregateAllComputersPage({
      computers: [{ nodeId: "comp-c", displayName: "Gamma", available: true }],
      limit: 3,
      fetchComputerPage: (computer) => Promise.resolve(datasets[computer.nodeId]),
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });

    expect(page.items.map((entry) => entry.item.id)).toEqual(["c1", "c2", "c3"]);
    expect(page.nextCursor).toBeUndefined();
  });

  it("clamps non-positive limit to 1", async () => {
    const fetchComputerPage = vi.fn((computer: ComputerDescriptor, options: { limit: number }) => {
      return Promise.resolve((datasets[computer.nodeId] ?? []).slice(0, options.limit));
    });
    const page = await aggregateAllComputersPage({
      computers: [{ nodeId: "comp-a", displayName: "Alpha", available: true }],
      limit: 0,
      fetchComputerPage,
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });

    expect(fetchComputerPage).toHaveBeenCalledWith(expect.anything(), { limit: 2 });
    expect(page.items).toHaveLength(1);
    expect(page.nextCursor).toBeDefined();
  });

  it("reports offline and mid-flight unreachable Computers without failing or corrupting the global cursor", async () => {
    const mixedComputers: ComputerDescriptor[] = [
      { nodeId: "comp-offline", displayName: "Offline Mac", available: false },
      { nodeId: "comp-a", displayName: "Alpha", available: true },
      { nodeId: "comp-b", displayName: "Beta", available: true },
    ];

    let failCompB = false;
    const fetchComputerPage = vi.fn(
      (computer: ComputerDescriptor, options: { limit: number; after?: AllComputersSortKey }) => {
        if (computer.nodeId === "comp-b" && failCompB) {
          return Promise.reject(new Error("503 Service Unavailable"));
        }
        return Promise.resolve(
          collectSortKeys(datasets, computer.nodeId)
            .sort((a, b) => compareAllComputersSortKey(a.sortKey, b.sortKey))
            .filter(
              (entry) => !options.after || compareAllComputersSortKey(entry.sortKey, options.after) > 0,
            )
            .slice(0, options.limit)
            .map((entry) => entry.item),
        );
      },
    );

    const page1 = await aggregateAllComputersPage({
      computers: mixedComputers,
      limit: 2,
      fetchComputerPage,
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });

    expect(fetchComputerPage).not.toHaveBeenCalledWith(
      expect.objectContaining({ nodeId: "comp-offline" }),
      expect.anything(),
    );
    expect(page1.items.map((entry) => `${entry.computerId}:${entry.item.id}`)).toEqual([
      "comp-b:b1",
      "comp-a:a1",
    ]);
    expect(page1.unavailableComputers).toEqual([
      { computerId: "comp-offline", computerName: "Offline Mac", reason: "offline" },
    ]);
    expect(page1.nextCursor).toBeDefined();

    failCompB = true;
    const page2 = await aggregateAllComputersPage({
      computers: mixedComputers,
      limit: 2,
      cursor: page1.nextCursor,
      fetchComputerPage,
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });

    expect(page2.items.map((entry) => `${entry.computerId}:${entry.item.id}`)).toEqual([
      "comp-a:a0",
      "comp-a:a2",
    ]);
    expect(page2.unavailableComputers).toEqual([
      { computerId: "comp-offline", computerName: "Offline Mac", reason: "offline" },
      {
        computerId: "comp-b",
        computerName: "Beta",
        reason: "unreachable",
        error: "503 Service Unavailable",
      },
    ]);
    expect(page2.nextCursor).toBeDefined();

    failCompB = false;
    const page2Retry = await aggregateAllComputersPage({
      computers: mixedComputers,
      limit: 2,
      cursor: page1.nextCursor,
      fetchComputerPage,
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });
    expect(page2Retry.items.map((entry) => `${entry.computerId}:${entry.item.id}`)).toEqual([
      "comp-a:a0",
      "comp-a:a2",
    ]);
    expect(page2Retry.unavailableComputers).toEqual([
      { computerId: "comp-offline", computerName: "Offline Mac", reason: "offline" },
    ]);

    const page3 = await aggregateAllComputersPage({
      computers: mixedComputers,
      limit: 2,
      cursor: page2.nextCursor,
      fetchComputerPage,
      sortKeyOf: (item, computer) => ({
        timestamp: item.updatedAt,
        computerId: computer.nodeId,
        resourceId: item.id,
      }),
    });
    expect(page3.items.map((entry) => `${entry.computerId}:${entry.item.id}`)).toEqual([
      "comp-b:b2",
      "comp-b:b3",
    ]);
  });

  it("rethrows client validation errors (TalosApiError invalidRequest/invalidCursor/invalidName and HTTP 400) instead of marking Computers unreachable", async () => {
    const onlineComputers: ComputerDescriptor[] = [
      { nodeId: "comp-a", displayName: "Alpha", available: true },
      { nodeId: "comp-b", displayName: "Beta", available: true },
    ];

    const validationErrors: Error[] = [
      new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "Agent list limit must be between 1 and 100.",
        localization: null,
      }),
      new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidCursor,
        message: "Invalid cursor.",
        localization: null,
      }),
      new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidName,
        message: "Invalid query name.",
        localization: null,
      }),
      new TalosHttpError({
        status: 400,
        statusText: "Bad Request",
        body: "Bad Request",
        url: "https://talos.test/v1/agents",
        method: "GET",
      }),
    ];

    for (const validationError of validationErrors) {
      await expect(
        aggregateAllComputersPage({
          computers: onlineComputers,
          limit: 10,
          fetchComputerPage: (computer) => {
            if (computer.nodeId === "comp-b") {
              return Promise.reject(validationError);
            }
            return Promise.resolve([datasets["comp-a"][0]]);
          },
          sortKeyOf: (item, computer) => ({
            timestamp: item.updatedAt,
            computerId: computer.nodeId,
            resourceId: item.id,
          }),
        }),
      ).rejects.toBe(validationError);
    }
  });
});

describe("Cross-Computer Agent naming helpers", () => {
  it("formats agent_name@computer_name with trimming", () => {
    expect(formatAgentQualifiedName("Researcher", "Studio Mac")).toBe("Researcher@Studio Mac");
    expect(formatAgentQualifiedName("  Researcher  ", "  Studio Mac  ")).toBe("Researcher@Studio Mac");
    expect(formatAgentQualifiedName("Researcher", "   ")).toBe("Researcher");
  });

  it("parses qualified names by splitting on the last @ when present", () => {
    expect(parseAgentQualifiedName("Researcher@Studio Mac")).toEqual({
      agentName: "Researcher",
      computerName: "Studio Mac",
    });
    expect(parseAgentQualifiedName("  Researcher @ Studio Mac  ")).toEqual({
      agentName: "Researcher",
      computerName: "Studio Mac",
    });
    expect(parseAgentQualifiedName("team@ops@Studio Mac")).toEqual({
      agentName: "team@ops",
      computerName: "Studio Mac",
    });
    expect(parseAgentQualifiedName("Researcher")).toEqual({
      agentName: "Researcher",
    });
    expect(parseAgentQualifiedName("Researcher@")).toEqual({
      agentName: "Researcher",
    });
  });
});
