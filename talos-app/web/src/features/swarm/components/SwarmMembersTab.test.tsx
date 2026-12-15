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
    worktreeCheckoutRoot: "/tmp/wt-a",
    worktreeBaseRev: "abc",
    landedRev: null,
    ownedPaths: ["src/a.ts"],
    exclusions: [],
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
];

describe("SwarmMembersTab", () => {
  it("groups members, switches model for waiting members, and sends direct off-board messages", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onInspect = vi.fn();
    modelsApi.list.mockResolvedValue({
      models: [
        {
          provider: "openai",
          id: "gpt-5",
          name: "GPT-5",
          selection_capabilities: { reasoning: "effort", default_reasoning_effort: "medium" },
        },
        {
          provider: "anthropic",
          id: "claude-4",
          name: "Claude 4",
          selection_capabilities: { reasoning: "none", default_reasoning_effort: null },
        },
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
          sessionId="sess-1"
          swarmId="sw-1"
        />
      </QueryClientProvider>,
    );

    expect(screen.getByText("Working (1)")).toBeVisible();
    expect(screen.getByText("Waiting (1)")).toBeVisible();
    expect(screen.getByText("Worktree")).toBeVisible();
    expect(screen.getByText("Inherit")).toBeVisible();
    expect(screen.getByText("Last post #3")).toBeVisible();
    expect(screen.getAllByText("Direct to member · not posted to board")).toHaveLength(2);

    const workingModelSelect = screen.getByLabelText("Member model @worker-a");
    expect(workingModelSelect).toBeDisabled();

    const waitingModelSelect = screen.getByLabelText("Member model @verifier");
    await waitFor(() => expect(waitingModelSelect).toBeEnabled());

    fireEvent.change(waitingModelSelect, { target: { value: "anthropic:claude-4" } });
    await waitFor(() =>
      expect(swarmApi.switchMemberModel).toHaveBeenCalledWith({
        swarmId: "sw-1",
        memberName: "verifier",
        modelSelection: {
          modelRef: { provider: "anthropic", id: "claude-4" },
          reasoningEffort: null,
        },
      }),
    );

    const directInput = screen.getByLabelText("Direct message @verifier");
    fireEvent.change(directInput, { target: { value: "Focus on edge cases" } });
    fireEvent.submit(directInput.closest("form")!);
    await waitFor(() =>
      expect(swarmApi.messageMember).toHaveBeenCalledWith({
        swarmId: "sw-1",
        memberName: "verifier",
        message: "Focus on edge cases",
      }),
    );
    expect(await screen.findByText("Sent directly to @verifier.")).toBeVisible();

    fireEvent.click(screen.getAllByRole("button", { name: "Transcript" })[0]);
    expect(onInspect).toHaveBeenCalledWith("worker-a");
  });
});
