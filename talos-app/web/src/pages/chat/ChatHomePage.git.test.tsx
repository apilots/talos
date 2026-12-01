// @vitest-environment jsdom
import userEvent from "@testing-library/user-event";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { render, composer, computer, startTurn } from "./ChatHomePage.test-support";
import { ChatHomePage } from "./ChatHomePage";

it("stages a named branch from the existing Project and submits it through the Turn contract", async () => {
  composer.real = true;
  useAppStore.setState({ activeProjectId: "project-1", composerDrafts: {
    [JSON.stringify(["test-scope", "embedded", "home"])]: "Implement the change",
  } });
  const gitCheckout = vi.fn().mockResolvedValue({ checkout: {
    checkoutRoot: "/workspace/alpha", currentBranch: "refs/heads/main",
    branches: [
      { name: "main", fullRef: "refs/heads/main", kind: "local" },
      { name: "origin/release", fullRef: "refs/remotes/origin/release", kind: "remoteTracking" },
    ],
  } });
  setTalosClientFactory(() => ({
    turns: { start: startTurn }, fs: { gitCheckout },
    automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  }) as unknown as TalosWebClient);
  render(<MemoryRouter><Routes>
    <Route path="/" element={<ChatHomePage />} />
    <Route path="/sessions/:sessionId" element={<p>Session started</p>} />
  </Routes></MemoryRouter>);
  fireEvent.click(await screen.findByRole("button", { name: "Additional settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Branch main" }));
  const search = screen.getByRole("searchbox", { name: "Search branches" });
  expect(search).toHaveFocus();
  expect(screen.queryByRole("button", { name: "origin/release" })).toBeNull();
  fireEvent.change(search, { target: { value: "no matching branch" } });
  fireEvent.click(screen.getByRole("button", { name: "Create and checkout new branch…" }));
  fireEvent.change(screen.getByRole("textbox", { name: "New branch name" }), { target: { value: "feature/local" } });
  fireEvent.click(screen.getByRole("button", { name: "Use new branch" }));
  expect(startTurn).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({
    projectId: "project-1",
    gitPlacement: { kind: "createBranch", name: "feature/local", baseRef: "refs/heads/main" },
  })));
  expect(gitCheckout).toHaveBeenCalledWith({ source: { kind: "project", projectId: "project-1" } });
});

it("retains Local Git choices when switching to the reserved Talo draft and back", async () => {
  const user = userEvent.setup();
  composer.real = true;
  computer.phase = "ready";
  useAppStore.setState({ activeProjectId: "project-1", composerDrafts: {
    [JSON.stringify(["test-scope", "embedded", "home"])]: "Local task",
    [JSON.stringify(["test-scope", "talo", "home"])]: "Cloud task",
  } });
  const gitCheckout = vi.fn().mockResolvedValue({ checkout: {
    checkoutRoot: "/workspace/alpha", currentBranch: "refs/heads/main",
    branches: [{ name: "main", fullRef: "refs/heads/main", kind: "local" }],
  } });
  setTalosClientFactory(() => ({
    turns: { start: startTurn }, fs: { gitCheckout },
    automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  }) as unknown as TalosWebClient);
  render(<MemoryRouter><ChatHomePage /></MemoryRouter>);
  await user.click(await screen.findByRole("button", { name: "Additional settings" }));
  await user.click(screen.getByRole("switch", { name: "New worktree" }));
  await user.keyboard("{Escape}");

  await user.click(screen.getByRole("button", { name: "Computer Local" }));
  const cloud = await screen.findByRole("menuitem", { name: "Cloud Talo" });
  expect(cloud).not.toHaveAttribute("aria-disabled", "true");
  fireEvent.click(cloud);
  expect(await screen.findByDisplayValue("Cloud task")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Additional settings" })).toBeNull();
  expect(screen.queryByRole("button", { name: /alpha/ })).toBeNull();

  await user.click(screen.getByRole("button", { name: "Computer Cloud Talo" }));
  const local = await screen.findByRole("menuitem", { name: "Local" });
  fireEvent.click(local);
  expect(await screen.findByDisplayValue("Local task")).toBeVisible();
  fireEvent.click(await screen.findByRole("button", { name: "Additional settings" }));
  expect(screen.getByRole("switch", { name: "New worktree" })).toBeChecked();
});
