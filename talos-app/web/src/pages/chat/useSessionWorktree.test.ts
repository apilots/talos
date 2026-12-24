// @vitest-environment jsdom
import { QueryClient } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { sessionCheckoutKey } from "@/shared/api/computer-queries";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { useSessionWorktree } from "./useSessionWorktree";

const gitWorktree = vi.hoisted(() => vi.fn());
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => Promise.resolve({ fs: { gitWorktree } }) }));
const sessionId = "session-1";
const stale = { checkout: "/old", unavailable: true, worktrees: [] };
const key = sessionCheckoutKey("scope", sessionId);

afterEach(() => {
  cleanup();
  gitWorktree.mockReset();
});

it("rechecks temporary access loss on reopen and clears the warning when access returns", async () => {
  const wrapper = createQueryWrapper();
  gitWorktree.mockResolvedValueOnce(stale).mockResolvedValueOnce({ ...stale, unavailable: false });
  const first = renderHook(() => useSessionWorktree("scope", sessionId, true), { wrapper });
  await waitFor(() => expect(first.result.current?.path).toBe("/old"));
  first.unmount();
  const reopened = renderHook(() => useSessionWorktree("scope", sessionId, true), { wrapper });
  await waitFor(() => expect(reopened.result.current).toBeUndefined());
  expect(gitWorktree).toHaveBeenCalledTimes(2);
  expect(gitWorktree).toHaveBeenLastCalledWith({ action: "status", sessionId });
});

it.each(["/moved", null])("repairs the same session and invalidates the previous checkout: %s", async (checkout) => {
  const queries = new QueryClient();
  queries.setQueryData(key, { checkout: null });
  gitWorktree.mockResolvedValueOnce(stale).mockResolvedValueOnce({ ...stale, worktrees: [
    { checkout: "/busy", sessionId: "another" }, { checkout: "/moved", sessionId: null },
  ] }).mockResolvedValueOnce({ checkout, unavailable: false, worktrees: [] });
  const { result } = renderHook(() => useSessionWorktree("scope", sessionId, true), { wrapper: createQueryWrapper(queries) });
  await waitFor(() => expect(result.current?.path).toBe("/old"));
  expect(await result.current?.list()).toEqual(["/moved"]);
  expect(gitWorktree).toHaveBeenLastCalledWith({ action: "list", sessionId });
  await act(async () => { await result.current?.repair(checkout); });
  expect(gitWorktree).toHaveBeenLastCalledWith(checkout ? { action: "rebind", sessionId, checkout } : { action: "unbind", sessionId });
  await waitFor(() => expect(result.current).toBeUndefined());
  expect(queries.getQueryState(key)?.isInvalidated).toBe(true);
});
