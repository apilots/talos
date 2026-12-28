// @vitest-environment jsdom

import "@testing-library/jest-dom/vitest";

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { ChatComposer } from "../components/ChatComposer";
import { ComposerContextUsageIndicator } from "../components/ComposerContextUsageIndicator";
import { createDefaultProjects, UNBOUND_PROJECT_ID } from "@/shared/types/domain";
import {
  getComposerInput,
  renderComposer,
  renderWithQueryClient,
} from "./ChatComposer.test-utils";

const apiMocks = vi.hoisted(() => ({
  readFsDirectory: vi.fn<typeof import("../api")["readFsDirectory"]>(),
  suggestSkills: vi.fn<typeof import("../api")["suggestSkills"]>(),
}));

vi.mock("../api", () => ({
  createFsDirectory: vi.fn(),
  readFsDirectory: apiMocks.readFsDirectory,
  suggestSkills: apiMocks.suggestSkills,
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("ChatComposer controls", () => {
  beforeEach(() => {
    apiMocks.readFsDirectory.mockResolvedValue({
      path: "/Users/xujiang",
      parent: null,
      entries: [{
        name: "data",
        path: "/Users/xujiang/data",
        kind: "directory",
        is_symlink: false, hidden: false,
        readable: true,
        writable: true,
      }],
      readable: true,
      writable: true,
    });
    apiMocks.suggestSkills.mockResolvedValue([]);
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: vi.fn(() => null),
        setItem: vi.fn(),
      },
    });
  });

  it("keeps context usage visible while a changed model awaits a fresh measurement", () => {
    const usage = { usedTokens: 200, contextWindowTokens: 1000, effectivePromptBudgetTokens: 800, measuredAt: 1 };
    const view = render(<ComposerContextUsageIndicator usage={usage} />);
    expect(screen.getByRole("img", { name: "Context usage: 20.0%" })).toBeInTheDocument();

    view.rerender(<ComposerContextUsageIndicator />);
    expect(screen.getByRole("img", { name: "Context usage: Updates after your next message" })).toHaveTextContent("—");
    expect(screen.getByRole("tooltip")).toHaveTextContent("Updates after your next message");

    view.rerender(<ComposerContextUsageIndicator usage={{ ...usage, usedTokens: 0 }} />);
    expect(screen.getByRole("img", { name: "Context usage: 0.0%" })).toBeInTheDocument();
    view.rerender(<ComposerContextUsageIndicator usage={{ ...usage, contextWindowTokens: 2000 }} />);
    expect(screen.getByRole("img", { name: "Context usage: 10.0%" })).toBeInTheDocument();
  });

  describe("narrow composer", () => {
    beforeEach(() => {
      vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    });

    it("keeps Home project and send controls outside the options popover", () => {
      renderComposer({
        agentProviderPicker: <button>Provider</button>,
        showProjectSelector: true,
        defaultPermissionMode: "askForApproval",
        onPermissionModeChange: vi.fn(),
      });
      expect(screen.getByRole("button", { name: /Model 1/ })).toBeVisible();
      expect(screen.getByRole("button", { name: "Send" })).toBeVisible();
      expect(screen.getByRole("button", { name: "Work in a project" })).toBeVisible();
      expect(screen.queryByText("Provider")).toBeNull();
      expect(screen.queryByText(/Ask for approval/)).toBeNull();
      expect(screen.queryByTestId("composer-context-usage")).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "More chat options" }));
      expect(screen.getByText("Provider")).toBeVisible();
      expect(screen.getByRole("button", { name: /Ask for approval/ })).toBeVisible();
      expect(screen.getByTestId("composer-context-usage")).toBeVisible();
    });

    it("opens fixed access without focusing the context tooltip", async () => {
      renderComposer({ defaultPermissionMode: "fullAccess", permissionModes: ["fullAccess"], onPermissionModeChange: vi.fn() });
      fireEvent.click(screen.getByRole("button", { name: "More chat options" }));
      expect(screen.getByText("Full access")).toBeVisible();
      await waitFor(() => expect(screen.getByRole("dialog")).toHaveFocus());
    });
  });

  it("changes the current agent access mode", () => {
    const onPermissionModeChange = vi.fn();
    renderComposer({ defaultPermissionMode: "fullAccess", permissionMode: "askForApproval", onPermissionModeChange });

    fireEvent.click(screen.getByRole("button", { name: /ask for approval/i }));
    fireEvent.click(screen.getByRole("button", { name: /approve for me/i }));

    expect(onPermissionModeChange).toHaveBeenCalledWith("approveForMe");
  });

  it("does not present a guessed permission mode while the computer is offline", () => {
    renderComposer({ disabled: true, defaultPermissionMode: "fullAccess", onPermissionModeChange: vi.fn() });
    expect(screen.getByText("Permissions unavailable")).toBeVisible();
    expect(screen.queryByText(/Full access/)).toBeNull();
  });

  it("closes the project picker when clicking outside the composer", () => {
    renderWithQueryClient(
      <div>
        <button type="button">Outside</button>
        <ChatComposer
          activeProjectId={UNBOUND_PROJECT_ID}
          draft=""
          isStreaming={false}
          models={[{ id: "mock:model-1", name: "Model 1", provider: "mock" }]}
          onCancel={vi.fn()}
          onDraftChange={vi.fn()}
          onModelChange={vi.fn()}
          onProjectChange={vi.fn()}
          onSend={vi.fn()}
          projects={createDefaultProjects()}
          selectedModel="mock:model-1"
          showProjectSelector
        />
      </div>,
    );

    fireEvent.click(screen.getByRole("button", { name: /work in a project/i }));
    expect(screen.getByPlaceholderText("Search projects")).toBeInTheDocument();

    fireEvent.pointerDown(screen.getByRole("button", { name: "Outside" }));

    expect(screen.queryByPlaceholderText("Search projects")).not.toBeInTheDocument();
  });

  it("keeps the project picker open while using project search", () => {
    renderComposer({ showProjectSelector: true });

    fireEvent.click(screen.getByRole("button", { name: /work in a project/i }));
    const searchInput = screen.getByPlaceholderText("Search projects");
    fireEvent.pointerDown(searchInput);

    expect(searchInput).toBeInTheDocument();
  });

  it("opens project directory selection in a dialog", async () => {
    renderComposer({ onCreateProject: vi.fn(), showProjectSelector: true });

    fireEvent.click(screen.getByRole("button", { name: /work in a project/i }));
    fireEvent.click(screen.getByRole("button", { name: "Add new project" }));
    fireEvent.click(screen.getByRole("button", { name: "Use an existing folder" }));

    expect(await screen.findByDisplayValue("/Users/xujiang")).toBeInTheDocument();
  });
});

it.each(["trigger", "composer"])("stages a remote worktree branch and leaves focus on the %s", (target) => {
  const stage = vi.fn();
  const settings = {
    context: {
      checkoutRoot: "/repository",
      currentBranch: "refs/heads/main",
      branches: [
        { name: "main", fullRef: "refs/heads/main", kind: "local" as const },
        { name: "origin/release", fullRef: "refs/remotes/origin/release", kind: "remoteTracking" as const },
      ],
    },
    onChange: stage,
  };
  renderComposer({ gitSettings: { ...settings, placement: { kind: "createWorktree" } } });
  const trigger = screen.getByRole("button", { name: "Additional settings" });
  const editor = getComposerInput();
  fireEvent.click(trigger);
  expect(screen.getByRole("switch", { name: "New worktree" })).toHaveAttribute("aria-checked", "true");
  fireEvent.click(screen.getByRole("button", { name: "Branch main" }));
  expect(screen.queryByRole("button", { name: "Create and checkout new branch…" })).toBeNull();
  vi.useFakeTimers();
  fireEvent.click(screen.getByRole("button", { name: "origin/release" }));
  expect(stage).toHaveBeenCalledWith({ kind: "createWorktree", baseRef: "refs/remotes/origin/release" });
  // Radix restores focus on the next task. The user can focus the editor first.
  if (target === "composer") editor.focus();
  act(() => { vi.advanceTimersByTime(0); });
  expect(target === "composer" ? editor : trigger).toHaveFocus();
});
