// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { WorktreeConfig } from "@talos/sdk-browser";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { SettingsWorktreesSection } from "./SettingsWorktreesSection";

const mocks = vi.hoisted(() => ({
  nodeId: "local",
  getWorktreeConfig: vi.fn(),
  updateWorktreeConfig: vi.fn(),
  listWorktreeInventory: vi.fn(),
  removeWorktreeInventory: vi.fn(),
}));

vi.mock("@/features/computers", () => ({
  useEnvironmentKey: () => "env-test",
  useSelectedComputerId: () => mocks.nodeId,
}));

vi.mock("../../api", () => ({
  getWorktreeConfig: mocks.getWorktreeConfig,
  updateWorktreeConfig: mocks.updateWorktreeConfig,
  listWorktreeInventory: mocks.listWorktreeInventory,
  removeWorktreeInventory: mocks.removeWorktreeInventory,
}));

describe("SettingsWorktreesSection", () => {
  beforeEach(() => {
    mocks.nodeId = "local";
    mocks.getWorktreeConfig.mockResolvedValue({
      type: "worktree",
      config: { root: null, fetch_before_create: false, ask_before_delete: true },
    });
    mocks.updateWorktreeConfig.mockImplementation((config: WorktreeConfig) =>
      Promise.resolve({ type: "worktree", config }),
    );
    mocks.listWorktreeInventory.mockResolvedValue({
      defaultRoot: "/Users/test/.talos/worktrees",
      repos: [
        {
          repoRoot: "/Users/test/repo",
          repoName: "talos",
          items: [
            {
              checkout: "/Users/test/.talos/worktrees/talos/active-wt",
              branch: "talos/active-wt",
              state: "active",
              dirty: false,
              sessions: [{ sessionId: "s-1", title: "Running task", activeTurn: true }],
            },
            {
              checkout: "/Users/test/.talos/worktrees/talos/dirty-wt",
              branch: "talos/dirty-wt",
              state: "idle",
              dirty: true,
              sessions: [{ sessionId: "s-2", title: "Dirty task", activeTurn: false }],
            },
            {
              checkout: "/Users/test/.talos/worktrees/talos/clean-wt",
              branch: "talos/clean-wt",
              state: "idle",
              dirty: false,
              sessions: [
                { sessionId: "s-3", title: "Clean task", activeTurn: false },
                { sessionId: "s-4", title: "Follow up", activeTurn: false },
              ],
            },
          ],
        },
      ],
    });
    mocks.removeWorktreeInventory.mockResolvedValue({
      removed: true,
      checkout: "/Users/test/.talos/worktrees/talos/clean-wt",
      branch: "talos/clean-wt",
    });
  });

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("saves worktree preferences, disables unsafe removals, and confirms clean removal", async () => {
    render(<SettingsWorktreesSection />, { wrapper: createQueryWrapper() });

    const rootInput = await screen.findByLabelText("Worktree root");
    fireEvent.change(rootInput, { target: { value: "/Users/test/custom-wt" } });
    fireEvent.click(screen.getByRole("switch", { name: "Fetch before creating worktrees" }));
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));

    await waitFor(() =>
      expect(mocks.updateWorktreeConfig).toHaveBeenCalledWith(
        { root: "/Users/test/custom-wt", fetch_before_create: true, ask_before_delete: true },
        "local",
      ),
    );

    expect(await screen.findByText("Clean task")).toBeInTheDocument();
    expect(screen.getByText("+1 more chats")).toBeInTheDocument();

    const removeButtons = screen.getAllByRole("button", { name: "Remove" });
    expect(removeButtons[0]).toBeDisabled();
    expect(removeButtons[1]).toBeDisabled();
    expect(removeButtons[2]).toBeEnabled();

    fireEvent.click(removeButtons[2]);
    const dialog = screen.getByRole("dialog");
    expect(dialog).toBeInTheDocument();
    const confirmRemove = screen.getAllByRole("button", { name: "Remove" }).at(-1)!;
    fireEvent.click(confirmRemove);

    await waitFor(() =>
      expect(mocks.removeWorktreeInventory).toHaveBeenCalledWith(
        "/Users/test/.talos/worktrees/talos/clean-wt",
        "local",
      ),
    );
    expect(document.body.textContent).not.toContain("talos.yaml");
  });

  it("closes an open removal dialog when switching Computers and honors persisted ask_before_delete", async () => {
    const view = render(<SettingsWorktreesSection />, { wrapper: createQueryWrapper() });

    // Unsaved draft toggle off must NOT bypass persisted ask_before_delete = true
    const askSwitch = await screen.findByRole("switch", { name: "Ask before deleting worktrees" });
    expect(askSwitch).toHaveAttribute("aria-checked", "true");
    fireEvent.click(askSwitch);
    expect(askSwitch).toHaveAttribute("aria-checked", "false");

    const cleanRemove = screen.getAllByRole("button", { name: "Remove" })[2];
    fireEvent.click(cleanRemove);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(mocks.removeWorktreeInventory).not.toHaveBeenCalled();

    // Switching Computers immediately clears the open confirmation modal
    mocks.nodeId = "remote-2";
    view.rerender(<SettingsWorktreesSection />);
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(mocks.removeWorktreeInventory).not.toHaveBeenCalled();
  });
});
