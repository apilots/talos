// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { focusManager, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import type { PropsWithChildren } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { useAgent, useAgents, useAgentProviders } from "./queries";

const mocks = vi.hoisted(() => ({ read: vi.fn(), list: vi.fn(), providers: vi.fn(), client: vi.fn() }));
vi.mock("../computers/hooks", () => ({ useProductScope: () => "review" }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: (target: unknown) => { mocks.client(target); return { agents: mocks, agentProviders: { list: mocks.providers } }; } }));
afterEach(() => { cleanup(); vi.useRealTimers(); vi.clearAllMocks(); });

it("queries Provider availability once per addressed Computer and waits while offline", async () => {
  vi.useFakeTimers();
  mocks.providers.mockImplementation(({ nodeId }: AppProtocol.GetNodeRequest) => Promise.resolve({ data: [
    { providerKind: "kernel", available: true },
    { providerKind: "codex", available: nodeId === "computer-a" },
  ] }));
  const cache = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, rerender, unmount } = renderHook(({ nodeId, online }) => useAgentProviders(nodeId, online), {
    wrapper, initialProps: { nodeId: "computer-a", online: false },
  });
  try {
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(mocks.providers).not.toHaveBeenCalled();
    rerender({ nodeId: "computer-a", online: true });
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(result.current.data?.data[1]?.available).toBe(true);
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(mocks.providers).toHaveBeenCalledExactlyOnceWith({ nodeId: "computer-a" });
    rerender({ nodeId: "computer-b", online: true });
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(result.current.data?.data[1]?.available).toBe(false);
    expect(mocks.providers.mock.calls).toEqual([[{ nodeId: "computer-a" }], [{ nodeId: "computer-b" }]]);
    expect(mocks.client.mock.calls).toEqual([[{ nodeId: "computer-a" }], [{ nodeId: "computer-b" }]]);
  } finally {
    unmount();
    cache.clear();
  }
});

it("returns an empty page without querying /v1/agents when All Computers has 0 computers", async () => {
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useAgents(undefined, "", true, []), { wrapper });
  try {
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data?.pages[0]).toEqual({
      data: [],
      hasMore: false,
      nextCursor: null,
      unavailableComputers: [],
    });
    expect(mocks.client).not.toHaveBeenCalled();
    expect(mocks.list).not.toHaveBeenCalled();
  } finally {
    unmount();
    cache.clear();
  }
});

it("recovers the selected definition after its Computer reconnects without remounting", async () => {
  vi.useFakeTimers();
  const ref = { nodeId: "computer-b", agentId: "reviewer" };
  const agent: AppProtocol.AgentInfo = {
    summary: { agentRef: ref, activity: null, conversationSessionId: "fixed-session", name: "Reviewer", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true },
    definition: { agentId: ref.agentId, conversationSessionId: "fixed-session", name: "Reviewer", enabled: true, description: "", providerKind: "kernel", definitionRevision: 1, system: false },
  };
  mocks.read.mockRejectedValueOnce(new TalosApiError({ code: AppProtocol.ErrorCode.ServiceUnavailable, message: "Computer is reconnecting", localization: null })).mockResolvedValue(agent);
  const cache = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result } = renderHook(() => useAgent(ref), { wrapper });
  await act(() => vi.advanceTimersByTimeAsync(1));
  expect(result.current.isError).toBe(true);
  await act(() => vi.advanceTimersByTimeAsync(5_001));
  expect({ data: result.current.data, error: result.current.error, calls: mocks.read.mock.calls.length }).toEqual({ data: agent, error: null, calls: 2 });
  cache.clear();
});

it("refreshes a filtered Agent list on window focus and scoped catalog invalidation", async () => {
  const cache = new QueryClient({ defaultOptions: { queries: { refetchOnWindowFocus: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const entry: AppProtocol.AgentSummary = {
    agentRef: { nodeId: "computer-b", agentId: "reviewer" }, activity: null, conversationSessionId: "fixed-session",
    name: "Reviewer", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: false,
  };
  mocks.list
    .mockResolvedValueOnce({ data: [entry], nextCursor: null })
    .mockResolvedValueOnce({ data: [{ ...entry, available: true }], nextCursor: null })
    .mockResolvedValueOnce({ data: [{ ...entry, available: true, name: "Code reviewer" }], nextCursor: null });
  focusManager.setFocused(false);
  const { result, unmount } = renderHook(() => useAgents("computer-b", "reviewer"), { wrapper });
  try {
    await waitFor(() => expect(result.current.data?.pages[0]?.data[0]).toEqual(entry));
    act(() => focusManager.setFocused(true));
    await waitFor(() => expect(result.current.data?.pages[0]?.data[0]?.available).toBe(true));
    await act(() => cache.invalidateQueries({ queryKey: ["talos", "review", "agents"] }));
    await waitFor(() => expect(result.current.data?.pages[0]?.data[0]?.name).toBe("Code reviewer"));
    expect(mocks.list.mock.calls).toEqual(Array.from({ length: 3 }, () => [
      { nodeId: "computer-b", query: "reviewer", cursor: undefined, limit: 50 },
    ]));
    expect(mocks.client).toHaveBeenCalledWith({ nodeId: "computer-b" });
  } finally {
    unmount();
    cache.clear();
    focusManager.setFocused(undefined);
  }
});

it("aggregates All Computers Agents concurrently and reports unavailable Computers", async () => {
  const mkNode = (nodeId: string, displayName: string, available: boolean): AppProtocol.NodeInfo => ({
    nodeId, displayName, mode: "remote", status: "enabled", health: available ? "healthy" : "unknown",
    leaseExpiresAt: null, lastHeartbeatAt: null, createdAt: 0, updatedAt: 0, ownerUserId: "u1", available, credentialExpiresAt: null, systemInfo: null,
  });
  const mkAgent = (nodeId: string, agentId: string, name: string, lastActivityAt: number): AppProtocol.AgentSummary => ({
    agentRef: { nodeId, agentId }, activity: { lastActivityAt }, conversationSessionId: `s-${agentId}`,
    name, enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true,
  });
  const computers = [
    mkNode("comp-a", "Studio Mac", true),
    mkNode("comp-b", "Cloud Box", true),
    mkNode("comp-off", "Offline Laptop", false),
  ];
  mocks.list.mockImplementation(({ nodeId }: AppProtocol.AgentListRequest) => {
    if (nodeId === "comp-a") return Promise.resolve({ data: [mkAgent("comp-a", "a1", "Researcher", 100)], nextCursor: null });
    if (nodeId === "comp-b") return Promise.reject(new Error("503 Service Unavailable"));
    return Promise.reject(new Error(`Unexpected node ${String(nodeId)}`));
  });
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useAgents(undefined, "", true, computers), { wrapper });
  try {
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data?.pages[0]).toEqual({
      data: [mkAgent("comp-a", "a1", "Researcher", 100)],
      nextCursor: null,
      unavailableComputers: [
        { computerId: "comp-off", computerName: "Offline Laptop", reason: "offline" },
        { computerId: "comp-b", computerName: "Cloud Box", reason: "unreachable", error: "503 Service Unavailable" },
      ],
      aggregated: true,
    });
    expect(mocks.client.mock.calls).toEqual([[{ nodeId: "comp-a" }], [{ nodeId: "comp-b" }]]);
  } finally {
    unmount();
    cache.clear();
  }
});

it("returns an empty page without querying /v1/agents when All Computers has 0 computers", async () => {
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useAgents(undefined, "", true, []), { wrapper });
  try {
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data?.pages[0]).toEqual({
      data: [],
      hasMore: false,
      nextCursor: null,
      unavailableComputers: [],
    });
    expect(mocks.client).not.toHaveBeenCalled();
    expect(mocks.list).not.toHaveBeenCalled();
  } finally {
    unmount();
    cache.clear();
  }
});

it("refreshes a pending ACP installation and stops when ready or disconnected", async () => {
  vi.useFakeTimers();
  const pending = { data: [{ providerKind: "pi", available: false, unavailableReason: "missingAdapter" }] };
  mocks.providers.mockResolvedValueOnce(pending).mockResolvedValueOnce({ data: [{ providerKind: "pi", available: true }] })
    .mockResolvedValueOnce(pending).mockRejectedValueOnce(new Error("offline"));
  const cache = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, rerender, unmount } = renderHook((id: string) => useAgentProviders(id, true), { wrapper, initialProps: "a" });
  try {
    await act(() => vi.advanceTimersByTimeAsync(5_100));
    expect(result.current.data?.data[0]?.available).toBe(true);
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(mocks.providers).toHaveBeenCalledTimes(2);
    rerender("b");
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(result.current.isError).toBe(false);
    await act(() => vi.advanceTimersByTimeAsync(65_100));
    expect(result.current.isError).toBe(true);
    expect(mocks.providers).toHaveBeenCalledTimes(4);
  } finally {
    unmount();
    cache.clear();
  }
});

it("returns an empty page without querying /v1/agents when All Computers has 0 computers", async () => {
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useAgents(undefined, "", true, []), { wrapper });
  try {
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data?.pages[0]).toEqual({
      data: [],
      hasMore: false,
      nextCursor: null,
      unavailableComputers: [],
    });
    expect(mocks.client).not.toHaveBeenCalled();
    expect(mocks.list).not.toHaveBeenCalled();
  } finally {
    unmount();
    cache.clear();
  }
});

it("recovers provider choices during Computer registration and bounds retries", async () => {
  vi.useFakeTimers();
  const unavailable = new TalosApiError({ code: AppProtocol.ErrorCode.ServiceUnavailable, message: "Computer is reconnecting", localization: null });
  const ready = { data: [{ providerKind: "pi", available: true }] };
  mocks.providers.mockRejectedValueOnce(unavailable).mockResolvedValueOnce(ready).mockRejectedValue(unavailable);
  const cache = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, rerender, unmount } = renderHook((id: string) => useAgentProviders(id, true), { wrapper, initialProps: "a" });
  try {
    await act(() => vi.advanceTimersByTimeAsync(1_100));
    expect(result.current.data).toEqual(ready);
    expect(result.current.isError).toBe(false);
    rerender("b");
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(result.current.isError).toBe(true);
    expect(mocks.providers).toHaveBeenCalledTimes(7);
  } finally {
    unmount();
    cache.clear();
  }
});

it("returns an empty page without querying /v1/agents when All Computers has 0 computers", async () => {
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useAgents(undefined, "", true, []), { wrapper });
  try {
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data?.pages[0]).toEqual({
      data: [],
      hasMore: false,
      nextCursor: null,
      unavailableComputers: [],
    });
    expect(mocks.client).not.toHaveBeenCalled();
    expect(mocks.list).not.toHaveBeenCalled();
  } finally {
    unmount();
    cache.clear();
  }
});
