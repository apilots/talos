// @vitest-environment jsdom
import { cleanup, render, screen, waitFor, act } from "@testing-library/react";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import { QueryObserver, useQueries, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { llmConfigKey, webSearchConfigKey, profileKey } from "@/features/settings";
import { AppProviders } from "./providers";

vi.mock("@/features/auth", () => ({ useAuthBootstrap: () => undefined }));
vi.mock("@/app/router", () => ({ router: {} }));
vi.mock("react-router-dom", () => ({ RouterProvider: () => <ActorSettings /> }));

let client: QueryClient;
const pending: Array<() => void> = [];
function settingsKeys(scope: string) {
  const environment = JSON.stringify([scope, "computer"]);
  return [llmConfigKey(environment), webSearchConfigKey(environment), profileKey(scope)];
}
function ActorSettings() {
  client = useQueryClient();
  const connection = useAppStore((state) => state.connection);
  const results = useQueries({ queries: settingsKeys(connectionScope(connection)).map((queryKey) => ({
    queryKey, queryFn: () => new Promise<string>((resolve) => {
      const userId = useAppStore.getState().connection.userId;
      if (userId === "alice") resolve("alice");
      else pending.push(() => resolve(userId));
    }),
  })) });
  return <p>{results.map((query) => query.data ?? "pending").join(":")}</p>;
}
afterEach(() => { cleanup(); client.clear(); pending.length = 0; });

it("clears old actor settings without cancelling the new actor's first requests", async () => {
  useAppStore.getState().setConnection({ connectionsEndpoint: "https://connections.talos.love", userId: "alice" });
  const oldKeys = settingsKeys(connectionScope(useAppStore.getState().connection));
  render(<AppProviders />);
  await screen.findByText("alice:alice:alice");
  act(() => useAppStore.getState().setConnection({ userId: "bob" }));
  await waitFor(() => expect(pending.length).toBeGreaterThanOrEqual(3));
  await act(() => { pending.forEach((resolve) => resolve());  return Promise.resolve(); });
  await screen.findByText("bob:bob:bob");
  await waitFor(() => {
    for (const key of oldKeys) expect(client.getQueryState(key)).toBeUndefined();
    for (const key of settingsKeys(connectionScope(useAppStore.getState().connection))) expect(client.getQueryData(key)).toBe("bob");
  });
});

it.each(["session", "session-history"])("recovers interrupted %s reads after a Desktop restart without retrying denied reads", async (resource) => {
  let notify!: (state: TalosRuntimeState) => void;
  vi.stubGlobal("talos", { onRuntimeState: (listener: typeof notify) => { notify = listener; } });
  useAppStore.getState().setConnection({ userId: "alice" });
  const scope = connectionScope(useAppStore.getState().connection);
  const view = render(<AppProviders />);
  const observe = (code: AppProtocol.ErrorCode) => {
    const queryFn = vi.fn().mockRejectedValueOnce(new TalosApiError({ code, message: "Failed", localization: null }))
      .mockResolvedValue("restored");
    const observer = new QueryObserver(client, { queryKey: ["talos", scope, resource, code], queryFn, retry: false });
    return { queryFn, observer, unsubscribe: observer.subscribe(() => {}) };
  };
  const interrupted = observe(AppProtocol.ErrorCode.InternalError);
  const denied = observe(AppProtocol.ErrorCode.PermissionDenied);
  try {
    await waitFor(() => expect(interrupted.observer.getCurrentResult().isError).toBe(true));
    const emit = (kind: TalosRuntimeState["kind"]) => act(() => notify({ kind, message: null }));
    emit("ready");
    emit("restarting");
    emit("starting");
    expect(interrupted.queryFn).toHaveBeenCalledTimes(1);
    emit("ready");
    await waitFor(() => expect(interrupted.observer.getCurrentResult().data).toBe("restored"));
    expect(interrupted.queryFn).toHaveBeenCalledTimes(2);
    expect(denied.queryFn).toHaveBeenCalledTimes(1);
  } finally {
    interrupted.unsubscribe();
    denied.unsubscribe();
    view.unmount();
    vi.unstubAllGlobals();
  }
});
