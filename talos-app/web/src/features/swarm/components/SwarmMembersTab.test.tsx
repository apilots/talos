// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { SwarmMembersTab } from "./SwarmMembersTab";

const swarmApi = vi.hoisted(() => ({
  messageMember: vi.fn(),
  switchMemberModel: vi.fn(),
}));

const modelsApi = vi.hoisted(() => ({
  list: vi.fn(),
}));

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      swarms: swarmApi,
      models: modelsApi,
      sessions: {
        history: () => Promise.resolve({ data: [], nextCursor: null, lastStableEventId: null }),
        activeTurn: () => Promise.resolve({ activeTurn: null, latestEventId: null, lastCompletedEventSeq: 0 }),
      },
      turns: {
        events: () => new Promise(() => undefined),
        input: vi.fn(),
      },
    }),
}));

afterEach(async () => {
  cleanup();
  swarmApi.messageMember.mockReset();
  swarmApi.switchMemberModel.mockReset();
  modelsApi.list.mockReset();
  await i18n.changeLanguage("en");
});

const members: AppProtocol.SwarmMemberInfo[] = [
  {
    swarmId: "sw-1",
    memberName: "worker-a",
    sessionId: "sub-a",
    agentPath: "/root/swarm_1_worker_a",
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
    memberName: "verifier",
    sessionId: "sub-v",
    agentPath: "/root/swarm_1_verifier",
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
    memberName: "retired-helper",
    sessionId: "sub-r",
    agentPath: "/root/swarm_1_retired",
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
} as AppProtocol.SwarmSummary;

describe("SwarmMembersTab", () => {
  it("pins coordinator, groups active/standing-by/retired, filters by search, jumps to board, and opens action drawer", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onInspect = vi.fn();
    const onJumpToBoardSeq = vi.fn();
    modelsApi.list.mockResolvedValue({
      models: [
        { provider: "openai", id: "gpt-5", name: "GPT-5", selection_capabilities: { reasoning: "effort", default_reasoning_effort: "medium" } },
        { provider: "anthropic", id: "claude-4", name: "Claude 4", selection_capabilities: { reasoning: "none", default_reasoning_effort: null } },
      ],
      defaultModelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
    });
    swarmApi.switchMemberModel.mockResolvedValue({ member: members[1] });
    swarmApi.messageMember.mockResolvedValue({
      swarmId: "sw-1",
      memberName: "verifier",
      sessionId: "sub-v",
      turnId: "turn-9",
      accepted: true,
    });

    render(
      <QueryClientProvider client={queryClient}>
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
      </QueryClientProvider>,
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
    fireEvent.click(await screen.findByRole("option", { name: "Claude 4" }));
    await waitFor(() =>
      expect(swarmApi.switchMemberModel).toHaveBeenCalledWith({
        coordinatorSessionId: "sess-1",
        swarmId: "sw-1",
        memberName: "verifier",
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
        memberName: "verifier",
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
