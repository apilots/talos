// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import type { PropsWithChildren } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { useAgent } from "./queries";

const mocks = vi.hoisted(() => ({ read: vi.fn() }));
vi.mock("../computers/hooks", () => ({ useProductScope: () => "review" }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ agents: { read: mocks.read } }) }));
afterEach(() => { cleanup(); vi.useRealTimers(); vi.clearAllMocks(); });

it("recovers the selected definition after its Worker reconnects without remounting", async () => {
  vi.useFakeTimers();
  const ref = { nodeId: "worker-b", agentId: "reviewer" };
  const agent: AppProtocol.PersonalAgentInfo = {
    summary: { agentRef: ref, activity: null, conversationSessionId: "fixed-session", name: "Reviewer", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true },
    definition: { agentId: ref.agentId, conversationSessionId: "fixed-session", name: "Reviewer", enabled: true, description: "", instructions: "Review code.", providerKind: "kernel", definitionRevision: 1, system: false },
  };
  mocks.read.mockRejectedValueOnce(new TalosApiError({ code: AppProtocol.ErrorCode.ServiceUnavailable, message: "Worker is reconnecting", localization: null })).mockResolvedValue(agent);
  const cache = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={cache}>{children}</QueryClientProvider>;
  const { result } = renderHook(() => useAgent(ref), { wrapper });
  await act(() => vi.advanceTimersByTimeAsync(1));
  expect(result.current.isError).toBe(true);
  await act(() => vi.advanceTimersByTimeAsync(5_001));
  expect({ data: result.current.data, error: result.current.error, calls: mocks.read.mock.calls.length }).toEqual({ data: agent, error: null, calls: 2 });
  cache.clear();
});
