// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { getComposerInput, renderControlledComposer, setComposerValue } from "./ChatComposer.test-utils";

afterEach(cleanup);

it("keeps one warning outside Waiting messages across sends and lets a failed rebind retry", async () => {
  const onSend = vi.fn();
  const list = vi.fn().mockResolvedValue(["/repo/moved"]);
  const repair = vi.fn().mockRejectedValueOnce(new Error("occupied")).mockResolvedValue(undefined);
  renderControlledComposer({ onSend, worktreeRecovery: { path: "/repo/old", list, repair } });
  const input = getComposerInput();
  expect(input).toBeEnabled();
  for (const text of ["first", "second"]) {
    setComposerValue(text);
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(text === "first" ? 1 : 2));
  }
  expect(screen.getByText("Worktree unavailable: /repo/old")).toBeInTheDocument();
  expect(screen.queryByText("Waiting messages")).not.toBeInTheDocument();
  expect(list).not.toHaveBeenCalled();
  for (const count of [1, 2]) {
    fireEvent.click(screen.getByRole("button", { name: "Rebind" }));
    fireEvent.click(await screen.findByRole("button", { name: "/repo/moved" }));
    await waitFor(() => expect(repair).toHaveBeenCalledTimes(count));
    await waitFor(() => expect(screen.getByRole("button", { name: "Rebind" })).toBeEnabled());
  }
  expect(repair.mock.calls[0][0]).toBe("/repo/moved");
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

it("hides previous checkout choices while refreshing and after a failed refresh", async () => {
  let failRefresh!: () => void;
  const refresh = new Promise<string[]>((_, reject) => { failRefresh = () => reject(new Error()); });
  const list = vi.fn().mockResolvedValueOnce(["/repo/old-choice"]).mockReturnValueOnce(refresh).mockResolvedValueOnce([]);
  renderControlledComposer({ worktreeRecovery: { path: "/merged", list, repair: vi.fn() } });
  const open = () => fireEvent.click(screen.getByRole("button", { name: "Rebind" }));
  const close = () => fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  open();
  expect(await screen.findByText("/repo/old-choice")).toBeInTheDocument();
  close();
  open();
  expect(await screen.findByText("Loading worktrees…")).toBeInTheDocument();
  expect(screen.queryByText("/repo/old-choice")).not.toBeInTheDocument();
  failRefresh();
  const error = await screen.findByText("Could not list worktrees. Reopen to retry.");
  expect(screen.queryByText("Loading worktrees…")).not.toBeInTheDocument();
  expect(screen.queryByText("/repo/old-choice")).not.toBeInTheDocument();
  close();
  open();
  expect(await screen.findByText("No eligible worktrees found.")).toBeInTheDocument();
  expect(error).not.toBeInTheDocument();
});

it("allows unbinding a merged worktree even when there is no replacement", async () => {
  const repair = vi.fn();
  renderControlledComposer({ worktreeRecovery: { path: "/merged", list: () => Promise.resolve([]), repair } });
  fireEvent.click(screen.getByRole("button", { name: "Rebind" }));
  expect(await screen.findByText("No eligible worktrees found.")).toBeInTheDocument();
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "Unbind" }));
  await waitFor(() => expect(repair).toHaveBeenCalled());
  expect(repair.mock.calls[0][0]).toBeNull();
});
