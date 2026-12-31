import { describe, expect, it, vi } from "vitest";
import {
  agentAllComputersSortKey,
  AppProtocol,
  fetchComputerAgentPage,
  listAllComputersAgents,
  MAX_AGENT_LIST_LIMIT,
  TalosApiError,
  TalosHttpError,
  type ComputerDescriptor,
} from "../index";

function makeAgent(options: {
  nodeId: string;
  agentId: string;
  lastActivityAt?: number | null;
  createdAt?: number;
  updatedAt?: number;
  withMetadata?: boolean;
}): AppProtocol.AgentSummary {
  const createdAt = options.createdAt ?? 100;
  const updatedAt = options.updatedAt ?? createdAt;
  const withMetadata = options.withMetadata ?? true;
  return {
    agentRef: { nodeId: options.nodeId, agentId: options.agentId },
    name: options.agentId,
    enabled: true,
    providerKind: "kernel",
    definitionRevision: 1,
    system: false,
    conversationSessionId: null,
    metadata: withMetadata
      ? {
          agentRef: { nodeId: options.nodeId, agentId: options.agentId },
          avatar: { type: "preset", shape: "orbit", color: "blue" },
          modelSelection: null,
          metadataRevision: 1,
          createdAt,
          updatedAt,
        }
      : null,
    available: true,
    activity:
      options.lastActivityAt !== undefined && options.lastActivityAt !== null
        ? { lastActivityAt: options.lastActivityAt }
        : null,
  };
}

describe("All Computers Agents pagination and sort key", () => {
  it("normalizes agentAllComputersSortKey timestamps to ms across activity, updatedAt, and createdAt", () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Alpha", available: true };
    const withActivity = makeAgent({
      nodeId: "comp-a",
      agentId: "a1",
      lastActivityAt: 1_700_000_500,
      createdAt: 1_700_000_100,
      updatedAt: 1_700_000_300,
    });
    expect(agentAllComputersSortKey(withActivity, computer)).toEqual({
      timestamp: 1_700_000_500_000,
      computerId: "comp-a",
      resourceId: "a1",
    });

    const withUpdated = makeAgent({
      nodeId: "comp-a",
      agentId: "a2",
      lastActivityAt: null,
      createdAt: 1_700_000_100,
      updatedAt: 1_700_000_400,
    });
    expect(agentAllComputersSortKey(withUpdated, computer)).toEqual({
      timestamp: 1_700_000_400_000,
      computerId: "comp-a",
      resourceId: "a2",
    });

    const withZeroUpdated = makeAgent({
      nodeId: "comp-a",
      agentId: "a3",
      lastActivityAt: null,
      createdAt: 1_700_000_200,
      updatedAt: 0,
    });
    expect(agentAllComputersSortKey(withZeroUpdated, computer)).toEqual({
      timestamp: 1_700_000_200_000,
      computerId: "comp-a",
      resourceId: "a3",
    });

    const msActivity = makeAgent({
      nodeId: "comp-a",
      agentId: "a4",
      lastActivityAt: 1_700_000_500_123,
    });
    expect(agentAllComputersSortKey(msActivity, computer)).toEqual({
      timestamp: 1_700_000_500_123,
      computerId: "comp-a",
      resourceId: "a4",
    });
  });

  it("clamps per-RPC agent list limit to 100 when caller requests limit = 100 (lookahead 101) without marking Computer unreachable", async () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Studio Mac", available: true };
    const allAgents = Array.from({ length: 105 }, (_, index) => {
      const rank = 105 - index;
      return makeAgent({
        nodeId: "comp-a",
        agentId: `agent-${String(rank).padStart(3, "0")}`,
        lastActivityAt: 1_700_000_000 + rank,
      });
    });

    const requestedLimits: Array<number | null | undefined> = [];
    const listComputerAgents = vi.fn(
      (_computerId: string, request: AppProtocol.AgentListRequest): Promise<AppProtocol.AgentListResponse> => {
        requestedLimits.push(request.limit);
        const rpcLimit = request.limit ?? 50;
        if (rpcLimit < 1 || rpcLimit > MAX_AGENT_LIST_LIMIT) {
          return Promise.reject(
            new TalosApiError({
              code: AppProtocol.ErrorCode.InvalidRequest,
              message: "Agent list limit must be between 1 and 100.",
              localization: null,
            }),
          );
        }
        const start = request.cursor ? Number(request.cursor) : 0;
        const slice = allAgents.slice(start, start + rpcLimit);
        const nextIndex = start + slice.length;
        return Promise.resolve({
          data: slice,
          nextCursor: nextIndex < allAgents.length ? String(nextIndex) : null,
        });
      },
    );

    const page1 = await listAllComputersAgents(
      {
        listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
        listComputerAgents,
      },
      { computers: [computer], limit: 100 },
    );

    expect(requestedLimits.length).toBeGreaterThanOrEqual(2);
    expect(requestedLimits.every((limit) => typeof limit === "number" && limit >= 1 && limit <= 100)).toBe(true);
    expect(requestedLimits).not.toContain(101);
    expect(page1.unavailableComputers).toEqual([]);
    expect(page1.items).toHaveLength(100);
    expect(page1.items[0]?.item.agentRef.agentId).toBe("agent-105");
    expect(page1.items[99]?.item.agentRef.agentId).toBe("agent-006");
    expect(page1.nextCursor).toBeDefined();

    const page2 = await listAllComputersAgents(
      {
        listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
        listComputerAgents,
      },
      { computers: [computer], limit: 100, cursor: page1.nextCursor },
    );

    expect(page2.unavailableComputers).toEqual([]);
    expect(page2.items.map((entry) => entry.item.agentRef.agentId)).toEqual([
      "agent-005",
      "agent-004",
      "agent-003",
      "agent-002",
      "agent-001",
    ]);
    expect(page2.nextCursor).toBeUndefined();
  });

  it("paginates Agents with updatedAt > createdAt and no sessions across multiple pages with zero skipped items", async () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Studio Mac", available: true };
    // Simulate a server ordering by createdAt DESC (three, two, one),
    // while updatedAt > createdAt puts them in updatedAt DESC order (one, two, three).
    const one = makeAgent({ nodeId: "comp-a", agentId: "one", lastActivityAt: null, createdAt: 100, updatedAt: 500 });
    const two = makeAgent({ nodeId: "comp-a", agentId: "two", lastActivityAt: null, createdAt: 200, updatedAt: 400 });
    const three = makeAgent({ nodeId: "comp-a", agentId: "three", lastActivityAt: null, createdAt: 300, updatedAt: 300 });
    const serverRows = [three, two, one];

    const listComputerAgents = vi.fn(
      (_computerId: string, request: AppProtocol.AgentListRequest): Promise<AppProtocol.AgentListResponse> => {
        const rpcLimit = request.limit ?? 50;
        const start = request.cursor ? Number(request.cursor) : 0;
        const slice = serverRows.slice(start, start + rpcLimit);
        const nextIndex = start + slice.length;
        return Promise.resolve({
          data: slice,
          nextCursor: nextIndex < serverRows.length ? String(nextIndex) : null,
        });
      },
    );

    const emitted: string[] = [];
    let cursor: string | undefined;
    do {
      const page = await listAllComputersAgents(
        {
          listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
          listComputerAgents,
        },
        { computers: [computer], limit: 1, cursor },
      );
      expect(page.unavailableComputers).toEqual([]);
      emitted.push(...page.items.map((entry) => entry.item.agentRef.agentId));
      cursor = page.nextCursor;
    } while (cursor !== undefined);

    expect(emitted).toEqual(["one", "two", "three"]);
  });

  it("never drops Agents with equal client-visible second timestamps sorted differently on the server", async () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Studio Mac", available: true };
    // Server has sub-second precision so returns [z, m, a]; client sees equal second-level lastActivityAt = 1000.
    const z = makeAgent({ nodeId: "comp-a", agentId: "z", lastActivityAt: 1000 });
    const m = makeAgent({ nodeId: "comp-a", agentId: "m", lastActivityAt: 1000 });
    const a = makeAgent({ nodeId: "comp-a", agentId: "a", lastActivityAt: 1000 });
    const serverRows = [z, m, a];

    const listComputerAgents = vi.fn(
      (_computerId: string, request: AppProtocol.AgentListRequest): Promise<AppProtocol.AgentListResponse> => {
        const rpcLimit = request.limit ?? 50;
        const start = request.cursor ? Number(request.cursor) : 0;
        const slice = serverRows.slice(start, start + rpcLimit);
        const nextIndex = start + slice.length;
        return Promise.resolve({
          data: slice,
          nextCursor: nextIndex < serverRows.length ? String(nextIndex) : null,
        });
      },
    );

    const emitted: string[] = [];
    let cursor: string | undefined;
    do {
      const page = await listAllComputersAgents(
        {
          listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
          listComputerAgents,
        },
        { computers: [computer], limit: 1, cursor },
      );
      emitted.push(...page.items.map((entry) => entry.item.agentRef.agentId));
      cursor = page.nextCursor;
    } while (cursor !== undefined);

    expect(emitted).toEqual(["a", "m", "z"]);
  });

  it("rethrows invalidRequest / HTTP 400 errors from listAllComputersAgents instead of marking Computer unreachable", async () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Studio Mac", available: true };

    await expect(
      listAllComputersAgents(
        {
          listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
          listComputerAgents: () =>
            Promise.reject(
              new TalosApiError({
                code: AppProtocol.ErrorCode.InvalidRequest,
                message: "Agent list limit must be between 1 and 100.",
                localization: null,
              }),
            ),
        },
        { computers: [computer], limit: 50 },
      ),
    ).rejects.toMatchObject({
      name: "TalosApiError",
      code: AppProtocol.ErrorCode.InvalidRequest,
    });

    await expect(
      listAllComputersAgents(
        {
          listComputers: () => Promise.resolve({ data: [], nextCursor: null, total: 0 }),
          listComputerAgents: () =>
            Promise.reject(
              new TalosHttpError({
                status: 400,
                statusText: "Bad Request",
                body: "Bad Request",
                url: "https://talos.test/v1/agents",
                method: "GET",
              }),
            ),
        },
        { computers: [computer], limit: 50 },
      ),
    ).rejects.toMatchObject({
      name: "TalosHttpError",
      status: 400,
    });
  });

  it("guards against repeated nextCursor loops in fetchComputerAgentPage", async () => {
    const computer: ComputerDescriptor = { nodeId: "comp-a", displayName: "Studio Mac", available: true };
    const one = makeAgent({ nodeId: "comp-a", agentId: "one", lastActivityAt: 100 });
    const listAgents = vi.fn().mockResolvedValue({
      data: [one],
      nextCursor: "stuck-cursor",
    });

    const items = await fetchComputerAgentPage(listAgents, computer, { limit: 10 });
    expect(items).toHaveLength(2);
    expect(listAgents).toHaveBeenCalledTimes(2);
  });
});
