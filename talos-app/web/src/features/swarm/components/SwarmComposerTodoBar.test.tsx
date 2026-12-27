// @vitest-environment jsdom
import type { SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberRole, SwarmSummary } from "../view";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "../source";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { SwarmComposerTodoBar } from "./SwarmComposerTodoBar";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};
const turnsStart = vi.hoisted(() => vi.fn());

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      turns: { start: turnsStart },
    }),
}));

afterEach(() => {
  cleanup();
  Object.values(swarmApi).forEach((fn) => fn.mockReset());
  turnsStart.mockReset();
});

const baseSwarm: SwarmSummary = {
  swarmId: "sw-todo",
  coordinatorSessionId: "sess-1",
  revision: 1,
  title: "Wave 6 UX",
  objective: "Ship docked composer todo",
  status: "active",
  planConfirmed: true,
  planPreview: {
    objective: "Ship docked composer todo",
    successCriteria: ["Checks pass"],
    members: [
      {
        name: "builder",
        role: "worker",
        workspaceMode: "worktree",
        ownedPaths: ["src/"],
        exclusions: [],
        responsibility: "Implement todo bar",
      },
      {
        name: "verifier",
        role: "verifier",
        workspaceMode: "inherit",
        ownedPaths: [],
        exclusions: [],
        responsibility: "Run verification",
      },
    ],
    maxConcurrency: 2,
    costWarning: null,
    rationale: null,
  },
  maxConcurrency: 2,
  budget: null,
  latestSeq: 4,
  coordinatorLastReadSeq: 4,
  lastBoardAt: 100,
  createdAt: 1,
  closedAt: null,
};

function memberFixture(
  memberName: string,
  role: SwarmMemberRole,
  activityState: SwarmMemberActivityState,
  landedRev: string | null = null,
): SwarmMemberInfo {
  return {
    swarmId: "sw-todo",
    memberName,
    memberId: `id-${memberName}`,
    revision: 1,
    sessionId: `sub-${memberName}`,

    role,
    workspaceMode: "worktree",
    worktreeCheckoutRoot: null,
    worktreeBaseRev: null,
    landedRev,
    completed: false,
    ownedPaths: [],
    exclusions: [],
    activityState,
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: null,
    lastReadSeq: 2,
    lastPostSeq: 2,
    createdAt: 1,
    removedAt: null,
  };
}

describe("SwarmComposerTodoBar", () => {
  it("renders expanded live checklist above composer with progress, latest post, and Open Swarm CTA", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onOpenSwarm = vi.fn();
    swarmApi.list.mockResolvedValue({ swarms: [baseSwarm] });
    swarmApi.get.mockResolvedValue({
      swarm: baseSwarm,
      members: [
        { ...memberFixture("builder", "worker", "waiting", "abcdef123456"), completed: true },
        memberFixture("verifier", "verifier", "working"),
      ],
      pendingApprovalCount: 0,
    });
    swarmApi.listBoard.mockResolvedValue({
      swarmId: "sw-todo",
      latestSeq: 4,
      posts: [
        {
          swarmId: "sw-todo",
          seq: 4,
          sender: "builder",
          recipients: ["verifier"],
          kind: "handoff",
          outcome: "done",
          replyToSeq: null,
          body: "Todo bar ready for verification",
          evidence: null,
          createdAt: 10,
        },
      ],
      hasMore: false,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmComposerTodoBar sessionId="sess-1" onOpenSwarm={onOpenSwarm} />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByText("1 of 2 done")).toBeVisible();
    expect(screen.getByText("Wave 6 UX")).toBeVisible();
    expect(screen.getByText("1 running")).toBeVisible();
    expect(screen.getByText("@builder")).toBeVisible();
    expect(screen.getByText("abcdef1")).toBeVisible();
    expect(screen.getByText("@verifier")).toBeVisible();
    expect(await screen.findByText("#4 @builder: Todo bar ready for verification")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: /@verifier/i }));
    expect(onOpenSwarm).toHaveBeenCalledWith("sw-todo");

    fireEvent.click(screen.getByRole("button", { name: "Open Swarm →" }));
    expect(onOpenSwarm).toHaveBeenCalledTimes(2);
  });

  it("uses member completion even when the available posts describe earlier work", async () => {
    const client = new QueryClient();
    swarmApi.list.mockResolvedValue({ swarms: [baseSwarm] });
    swarmApi.get.mockResolvedValue({
      swarm: baseSwarm,
      members: [
        memberFixture("builder", "worker", "removed", "abcdef123456"),
        { ...memberFixture("verifier", "verifier", "waiting"), completed: true },
      ],
      pendingApprovalCount: 0,
    });
    swarmApi.listBoard.mockResolvedValue({
      latestSeq: 4,
      posts: [{ seq: 4, sender: "builder", kind: "landing", outcome: "done", body: "Earlier work" }],
      hasMore: true,
    });
    render(
      <QueryClientProvider client={client}><SwarmSource value={swarmApi}>
        <SwarmComposerTodoBar sessionId="sess-1" onOpenSwarm={vi.fn()} />
      </SwarmSource></QueryClientProvider>,
    );
    expect(await screen.findByText("#4 @builder: Earlier work")).toBeVisible();
    expect(screen.getByText("1 of 2 done")).toBeVisible();
  });

  it("supports inline Confirm & start Swarm for pendingConfirmation and collapses by default when completed", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const pendingSwarm: SwarmSummary = {
      ...baseSwarm,
      status: "pendingConfirmation",
      planConfirmed: false,
    };
    swarmApi.list.mockResolvedValue({ swarms: [pendingSwarm] });
    swarmApi.get.mockResolvedValue({ swarm: pendingSwarm, members: [], pendingApprovalCount: 0 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-todo", latestSeq: 0, posts: [], hasMore: false });
    swarmApi.confirm.mockResolvedValue({ swarm: { ...pendingSwarm, status: "active", planConfirmed: true } });
    turnsStart.mockResolvedValue({ turnId: "t-1" });

    const { rerender } = render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmComposerTodoBar sessionId="sess-1" onOpenSwarm={vi.fn()} />
      </SwarmSource></QueryClientProvider>,
    );

    const confirmBtn = await screen.findByRole("button", { name: "Confirm & start Swarm" });
    fireEvent.click(confirmBtn);
    await waitFor(() => expect(swarmApi.confirm).toHaveBeenCalledWith(
      expect.objectContaining({ coordinatorSessionId: "sess-1", swarmId: "sw-todo", revision: 1, clientRequestId: expect.stringMatching(/^[0-9a-f-]{36}$/) as unknown }),
    ));
    expect(turnsStart).not.toHaveBeenCalled();

    const completedSwarm: SwarmSummary = {
      ...baseSwarm,
      swarmId: "sw-done",
      status: "completed",
      planConfirmed: true,
    };
    swarmApi.list.mockResolvedValue({ swarms: [completedSwarm] });
    swarmApi.get.mockResolvedValue({
      swarm: completedSwarm,
      members: [memberFixture("builder", "worker", "waiting")],
      pendingApprovalCount: 0,
    });
    await queryClient.invalidateQueries();
    rerender(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmComposerTodoBar sessionId="sess-1" onOpenSwarm={vi.fn()} />
      </SwarmSource></QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByText("Completed")).toBeVisible());
    expect(screen.queryByText("@builder")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Toggle Swarm checklist" }));
    expect(screen.getByText("@builder")).toBeVisible();
  });
});
