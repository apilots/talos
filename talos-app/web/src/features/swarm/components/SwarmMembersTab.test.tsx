// @vitest-environment jsdom
import type { SwarmMemberInfo, SwarmSummary } from "../view";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "../source";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { SwarmMembersTab } from "./SwarmMembersTab";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};

afterEach(async () => {
  cleanup();
  swarmApi.messageMember.mockReset();
  swarmApi.switchMemberModel.mockReset();
  await i18n.changeLanguage("en");
});

const members: SwarmMemberInfo[] = [
  {
    swarmId: "sw-1",
    memberId: "worker-a-id",
    revision: 1,
    completed: false,
    memberName: "worker-a",
    sessionId: "sub-a",

    role: "worker",
    workspaceMode: "worktree",
    worktreeCheckoutRoot: "/tmp/worktrees/wt-a",
    worktreeBaseRev: "abc1234",
    landedRev: "fedcba987654",
    ownedPaths: ["src/a.ts"],
    exclusions: ["src/b.ts"],
    activityState: "working",
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
    lastReadSeq: 3,
    lastPostSeq: 3,
    createdAt: 1,
    removedAt: null,
  },
  {
    swarmId: "sw-1",
    memberId: "verifier-id",
    revision: 1,
    completed: false,
    memberName: "verifier",
    availableModels: [{ label: "Claude 4", selection: { modelRef: { provider: "anthropic", id: "claude-4" }, reasoningEffort: null } }],
    sessionId: "sub-v",
    role: "verifier",
    workspaceMode: "inherit",
    worktreeCheckoutRoot: null,
    worktreeBaseRev: null,
    landedRev: null,
    ownedPaths: [],
    exclusions: [],
    activityState: "waiting",
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
    lastReadSeq: 3,
    lastPostSeq: 2,
    createdAt: 1,
    removedAt: null,
  },
  {
    swarmId: "sw-1",
    memberId: "retired-helper-id",
    revision: 1,
    completed: false,
    memberName: "retired-helper",
    sessionId: "sub-r",

    role: "worker",
    workspaceMode: "inherit",
    worktreeCheckoutRoot: null,
    worktreeBaseRev: null,
    landedRev: null,
    ownedPaths: [],
    exclusions: [],
    activityState: "removed",
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: null,
    lastReadSeq: 1,
    lastPostSeq: 1,
    createdAt: 1,
    removedAt: 2,
  },
];

const rootSession = {
  id: "sess-1",
  nodeId: "embedded",
  modelSelection: { modelRef: { provider: "anthropic", id: "claude-opus" }, reasoningEffort: "high" },
} as AppProtocol.SessionInfo;

const swarmSummary = {
  swarmId: "sw-1",
  coordinatorSessionId: "sess-1",
  revision: 1,
  title: "Parser team",
  objective: "Coordinate parallel parser refactor",
  status: "active",
  planConfirmed: true,
  planPreview: null,
  maxConcurrency: 4,
  budget: null,
  latestSeq: 5,
  coordinatorLastReadSeq: 4,
  lastBoardAt: 100,
  createdAt: 1,
  closedAt: null,
} as SwarmSummary;

describe("SwarmMembersTab", () => {
  it("pins coordinator, groups active/standing-by/retired, filters by search, jumps to board, and opens action drawer", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onInspect = vi.fn();
    const onJumpToBoardSeq = vi.fn();
    swarmApi.switchMemberModel.mockResolvedValue({ member: members[1] });
    swarmApi.messageMember.mockResolvedValue({
      swarmId: "sw-1",
      memberName: "verifier",
      sessionId: "sub-v",
      turnId: "turn-9",
      accepted: true,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmMembersTab
          computerId="embedded"
          inspectedMemberName={null}
          members={members}
          onInspectMember={onInspect}
          onJumpToBoardSeq={onJumpToBoardSeq}
          rootSession={rootSession}
          sessionId="sess-1"
          swarm={swarmSummary}
          swarmId="sw-1"
        />
      </SwarmSource></QueryClientProvider>,
    );

    expect(screen.getByText("@coordinator")).toBeVisible();
    expect(screen.getByText("claude-opus")).toBeVisible();
    expect(screen.getByText("Coordinate parallel parser refactor")).toBeVisible();
    expect(screen.getByText("ACTIVE")).toBeVisible();
    expect(screen.getByText("STANDING BY")).toBeVisible();
    expect(screen.getByText("RETIRED")).toBeVisible();
    expect(screen.queryByText("@retired-helper")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /RETIRED/i }));
    expect(screen.getByText("@retired-helper")).toBeVisible();

    expect(screen.getByText("…/worktrees/wt-a")).toBeVisible();
    expect(screen.getByText("Landed fedcba9")).toBeVisible();
    expect(screen.getByText("Excluded: src/b.ts")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Jump to #3" }));
    expect(onJumpToBoardSeq).toHaveBeenCalledWith(3);

    const actionButtons = screen.getAllByRole("button", { name: "Actions" });
    fireEvent.click(actionButtons[0]);
    expect(screen.getByRole("combobox", { name: "Member model @worker-a" })).toBeDisabled();

    fireEvent.click(screen.getAllByRole("button", { name: "Actions" })[0]);
    const waitingModelSelect = screen.getByRole("combobox", { name: "Member model @verifier" });
    await waitFor(() => expect(waitingModelSelect).toBeEnabled());

    fireEvent.keyDown(waitingModelSelect, { key: "ArrowDown" });
    const permitted = await screen.findByRole("option", { name: "Claude 4" });
    expect(screen.queryByRole("option", { name: "GPT-5" })).not.toBeInTheDocument();
    fireEvent.click(permitted);
    await waitFor(() =>
      expect(swarmApi.switchMemberModel).toHaveBeenCalledWith({
        coordinatorSessionId: "sess-1",
        swarmId: "sw-1",
        memberId: "verifier-id", revision: 1, clientRequestId: expect.stringMatching(/^[0-9a-f-]{36}$/) as unknown,
        modelSelection: { modelRef: { provider: "anthropic", id: "claude-4" }, reasoningEffort: null },
      }),
    );

    const directInput = screen.getByLabelText("Direct message @verifier");
    fireEvent.change(directInput, { target: { value: "Focus on edge cases" } });
    fireEvent.submit(directInput.closest("form")!);
    await waitFor(() =>
      expect(swarmApi.messageMember).toHaveBeenCalledWith({
        coordinatorSessionId: "sess-1",
        swarmId: "sw-1",
        memberId: "verifier-id", revision: 1, clientRequestId: expect.stringMatching(/^[0-9a-f-]{36}$/) as unknown,
        message: "Focus on edge cases",
      }),
    );
    expect(await screen.findByText("Sent directly to @verifier.")).toBeVisible();

    fireEvent.change(screen.getByLabelText("Search members"), { target: { value: "worker-a" } });
    expect(screen.queryByText("@verifier")).toBeNull();
    expect(screen.getByText("@worker-a")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Transcript" }));
    expect(onInspect).toHaveBeenCalledWith("worker-a");

    onInspect.mockClear();
    fireEvent.click(screen.getByText("@worker-a"));
    expect(onInspect).toHaveBeenCalledWith("worker-a");
  });
});
