// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { GitConfig } from "@talos/sdk-browser";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { SettingsGitSection } from "./SettingsGitSection";

const mocks = vi.hoisted(() => ({
  nodeId: "local",
  getGitConfig: vi.fn(),
  updateGitConfig: vi.fn(),
}));

vi.mock("@/features/computers", () => ({
  useEnvironmentKey: () => "env-test",
  useSelectedComputerId: () => mocks.nodeId,
}));

vi.mock("../../api", () => ({
  getGitConfig: mocks.getGitConfig,
  updateGitConfig: mocks.updateGitConfig,
}));

describe("SettingsGitSection", () => {
  beforeEach(() => {
    mocks.nodeId = "local";
    mocks.getGitConfig.mockResolvedValue({
      type: "git",
      config: {
        branch_prefix: "talos/",
        pr_merge_method: "squash",
        always_force_push: false,
        create_draft_prs: false,
        commit_instructions: "",
        pr_instructions: "",
      },
    });
    mocks.updateGitConfig.mockImplementation((config: GitConfig) =>
      Promise.resolve({ type: "git", config }),
    );
  });

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("updates live branch preview, toggles options, and saves Git config", async () => {
    render(<SettingsGitSection />, { wrapper: createQueryWrapper() });

    const prefixInput = await screen.findByLabelText("Branch prefix");
    expect(screen.getByText("talos/fix-payment-tests")).toBeInTheDocument();

    fireEvent.change(prefixInput, { target: { value: "feat/" } });
    expect(screen.getByText("feat/fix-payment-tests")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: "Rebase" }));
    fireEvent.click(screen.getByRole("switch", { name: "Always force push" }));
    fireEvent.click(screen.getByRole("switch", { name: "Create draft pull requests" }));
    fireEvent.change(screen.getByLabelText("Commit instructions"), {
      target: { value: "Use Conventional Commits." },
    });
    fireEvent.change(screen.getByLabelText("Pull request instructions"), {
      target: { value: "Include test results." },
    });

    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));

    await waitFor(() =>
      expect(mocks.updateGitConfig).toHaveBeenCalledWith(
        {
          branch_prefix: "feat/",
          pr_merge_method: "rebase",
          always_force_push: true,
          create_draft_prs: true,
          commit_instructions: "Use Conventional Commits.",
          pr_instructions: "Include test results.",
        },
        "local",
      ),
    );
    expect(document.body.textContent).not.toContain("talos.yaml");
  });

  it("drops stale drafts and loads the newly selected Computer config when switching Computers", async () => {
    mocks.getGitConfig.mockImplementation((nodeId?: string) =>
      Promise.resolve({
        type: "git",
        config: {
          branch_prefix: nodeId === "remote-2" ? "work/" : "talos/",
          pr_merge_method: nodeId === "remote-2" ? "merge" : "squash",
          always_force_push: false,
          create_draft_prs: false,
          commit_instructions: "",
          pr_instructions: "",
        },
      }),
    );

    const view = render(<SettingsGitSection />, { wrapper: createQueryWrapper() });
    const prefixInput = await screen.findByLabelText("Branch prefix");
    expect(prefixInput).toHaveValue("talos/");

    fireEvent.change(prefixInput, { target: { value: "unsaved-local/" } });
    expect(prefixInput).toHaveValue("unsaved-local/");

    mocks.nodeId = "remote-2";
    view.rerender(<SettingsGitSection />);

    await waitFor(() =>
      expect(screen.getByLabelText("Branch prefix")).toHaveValue("work/"),
    );
    expect(screen.getByRole("button", { name: "Save changes" })).toBeDisabled();
  });
});
