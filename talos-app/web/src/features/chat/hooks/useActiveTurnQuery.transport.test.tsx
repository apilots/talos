// @vitest-environment jsdom
import { createElement, type PropsWithChildren } from "react";
import { QueryClient, QueryClientProvider, focusManager } from "@tanstack/react-query";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useActiveTurnQuery } from "./useChatQueries";
import { useAppStore } from "@/shared/store/app-store";

const api = vi.hoisted(() => ({ read: vi.fn<typeof import("../api").getActiveTurn>() }));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), getActiveTurn: api.read }));
afterEach(() => { cleanup(); focusManager.setFocused(undefined); vi.useRealTimers(); api.read.mockReset(); });

it("polls running snapshots only while the incremental subscription is unavailable", async () => {
  vi.useFakeTimers();
  focusManager.setFocused(true);
  useAppStore.getState().resetStream("transport-session");
  api.read.mockResolvedValue({ activeTurn: null, lastCompletedEventSeq: 0, latestEventId: null });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
  const wrapper = ({ children }: PropsWithChildren) => createElement(QueryClientProvider, { client }, children);
  renderHook(() => useActiveTurnQuery("transport-session"), { wrapper });
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  expect(api.read).toHaveBeenCalledOnce();
  act(() => useAppStore.getState().setStreamMeta("transport-session", { observationConnected: true }));
  await act(async () => { await vi.advanceTimersByTimeAsync(8_000); });
  expect(api.read).toHaveBeenCalledOnce();
  act(() => useAppStore.getState().setStreamMeta("transport-session", { observationConnected: false }));
  await act(async () => { await vi.advanceTimersByTimeAsync(4_000); });
  expect(api.read).toHaveBeenCalledTimes(2);
});
