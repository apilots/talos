// @vitest-environment jsdom
import { createElement, type PropsWithChildren } from "react";
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useSessionQuery } from "@/features/chat/hooks/useChatQueries";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { productQueries, sessionDetailKey } from "./computer-queries";

function requestUrl(url: Parameters<typeof fetch>[0]): string {
  return typeof url === "string" ? url : url instanceof URL ? url.href : url.url;
}

afterEach(() => {
  cleanup();
  productQueries.clear();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(window, "talos");
  useAppStore.setState(useAppStore.getInitialState());
  window.history.replaceState(null, "", "/");
});

it.each([false, true])("separates Agent identity queries from ordinary Session metadata (Desktop=%s)", async desktop => {
  const invoke = vi.fn().mockImplementation((method: string, params: { includeAgentIdentity?: boolean }) => Promise.resolve({
    status: "success", data: method === "desktop/computerIdentity" ? { nodeId: "computer" }
      : { session: { id: "session", nodeId: "local", ...(params.includeAgentIdentity ? { agentId: "reviewer" } : {}) } },
  }));
  if (desktop) Object.defineProperty(window, "talos", { configurable: true, value: { invoke } });
  const http = vi.fn<typeof fetch>().mockImplementation(url => Promise.resolve(Response.json({ status: "success", data: {
    session: { id: "session", nodeId: "computer", ...(requestUrl(url).includes("includeAgentIdentity=true") ? { agentId: "reviewer" } : {}) },
  } })));
  vi.stubGlobal("fetch", http);
  useAppStore.getState().setConnection({ userId: "alice", authStatus: "authenticated", authToken: "token" });
  const scope = connectionScope(useAppStore.getState().connection);
  window.history.replaceState(null, "", "/agents/computer/reviewer");
  const wrapper = ({ children }: PropsWithChildren) => createElement(QueryClientProvider, { client: productQueries }, children);
  const ordinary = renderHook(() => useSessionQuery("session"), { wrapper });
  await waitFor(() => expect(ordinary.result.current.isSuccess).toBe(true));
  expect(ordinary.result.current.data?.agentId).toBeUndefined();
  const agent = renderHook(() => useSessionQuery("session", true, { includeAgentIdentity: true }), { wrapper });
  await waitFor(() => expect(agent.result.current.data?.agentId).toBe("reviewer"));
  expect(productQueries.getQueryData(sessionDetailKey(scope, "session", "computer"))).toMatchObject({ session: { id: "session" } });
  expect(productQueries.getQueryData(sessionDetailKey(scope, "session", "computer", true))).toMatchObject({ session: { agentId: "reviewer" } });
  expect(ordinary.result.current.data?.agentId).toBeUndefined();
  if (desktop) {
    expect(invoke).toHaveBeenCalledWith("session/get", { sessionId: "session", includeAgentIdentity: true }, expect.anything());
    expect(http).not.toHaveBeenCalled();
  } else {
    expect(http.mock.calls.map(([url]) => requestUrl(url))).toEqual([
      expect.stringContaining("/v1/sessions/session"), expect.stringContaining("/v1/sessions/session?includeAgentIdentity=true"),
    ]);
  }
});
