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

it.each([false, true])("reads the stored Provider and optional Agent in one scoped Session query (Desktop=%s)", async desktop => {
  function session(id: string) {
    return { id, nodeId: desktop ? "local" : "computer", providerKind: "kernel",
      ...(id === "dedicated" ? { boundAgentId: "reviewer" } : {}) };
  }
  const invoke = vi.fn().mockImplementation((method: string, params: { sessionId: string }) => Promise.resolve({
    status: "success", data: method === "desktop/computerIdentity" ? { nodeId: "computer" }
      : { session: session(params.sessionId) },
  }));
  if (desktop) Object.defineProperty(window, "talos", { configurable: true, value: { invoke } });
  const http = vi.fn<typeof fetch>().mockImplementation(url => Promise.resolve(Response.json({ status: "success", data: {
    session: session(requestUrl(url).includes("/dedicated") ? "dedicated" : "ordinary"),
  } })));
  vi.stubGlobal("fetch", http);
  useAppStore.getState().setConnection({ userId: "alice", authStatus: "authenticated", authToken: "token" });
  const scope = connectionScope(useAppStore.getState().connection);
  window.history.replaceState(null, "", "/agents/computer/reviewer");
  const wrapper = ({ children }: PropsWithChildren) => createElement(QueryClientProvider, { client: productQueries }, children);
  for (const id of ["ordinary", "dedicated"]) {
    const query = renderHook(() => useSessionQuery(id), { wrapper });
    await waitFor(() => expect(query.result.current.data).toMatchObject({ id, providerKind: "kernel" }));
    expect(query.result.current.data?.boundAgentId).toBe(session(id).boundAgentId);
    expect(productQueries.getQueryData(sessionDetailKey(scope, id, "computer"))).toMatchObject({
      session: { id, providerKind: "kernel", ...(id === "dedicated" ? { boundAgentId: "reviewer" } : {}) },
    });
    expect(productQueries.getQueryData(sessionDetailKey(scope, id, "other"))).toBeUndefined();
    if (desktop) expect(invoke).toHaveBeenCalledWith("session/get", { sessionId: id }, expect.anything());
  }
  if (desktop) expect(http).not.toHaveBeenCalled();
  else expect(http.mock.calls.map(([url]) => requestUrl(url))).toEqual([
    expect.stringMatching(/\/v1\/sessions\/ordinary$/), expect.stringMatching(/\/v1\/sessions\/dedicated$/),
  ]);
});
