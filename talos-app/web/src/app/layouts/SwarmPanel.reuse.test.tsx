// @vitest-environment jsdom
import type { SwarmMemberActivityState, SwarmMemberInfo, SwarmSummary } from "@/features/swarm";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "@/features/swarm";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { SwarmPanel } from "./SwarmPanel";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};

const turnsStart = vi.hoisted(() => vi.fn());

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      models: { list: () => Promise.resolve({ models: [] }) },
      sessions: {
        get: () => Promise.resolve({ session: { id: "root", nodeId: "embedded", modelSelection: null } }),
        history: () => Promise.resolve({ data: [], nextCursor: null, lastStableEventId: null }),
        activeTurn: () => Promise.resolve({ activeTurn: null, latestEventId: null, lastCompletedEventSeq: 0 }),
      },
      turns: { events: () => new Promise(() => undefined), input: vi.fn(), start: turnsStart },
    }),
}));

afterEach(async () => {
  cleanup();
  Object.values(swarmApi).forEach((fn) => fn.mockReset());
  turnsStart.mockReset();
  useAppStore.setState({ workspaceWindows: [], workspaceActiveKey: null, workspaceOpen: false });
  await i18n.changeLanguage("en");
});

const completedSwarm: SwarmSummary = {
  swarmId: "sw-10",
  coordinatorSessionId: "root",
  revision: 1,
  title: "Wave 5",
  objective: "Ship reuse & polish",
  status: "completed",
  planConfirmed: true,
  planPreview: null,
  maxConcurrency: 4,
  budget: null,
  latestSeq: 4,
  coordinatorLastReadSeq: 4,
  lastBoardAt: 1700000100,
  createdAt: 1700000000,
  closedAt: 1700000200,
};

function makeMember(name: string, activityState: SwarmMemberActivityState): SwarmMemberInfo {
  return {
    swarmId: "sw-10",
    memberId: name + "-id",
    revision: 1,
    completed: false,
    memberName: name,
    sessionId: `sub-${name}`,

    role: "worker",
    workspaceMode: "worktree",
    worktreeCheckoutRoot: `/tmp/wt-${name}`,
    worktreeBaseRev: "abc",
    landedRev: null,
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
    removedAt: activityState === "removed" ? 10 : null,
  };
}

describe("SwarmPanel reuse, + New, active badge, and Overview team strip", () => {
  it("shows active+standing member count, SwarmResumeForm, Overview team strip jump, and + New back toggle", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const members = [
      makeMember("alpha", "waiting"),
      makeMember("beta", "working"),
      makeMember("retired-one", "removed"),
    ];
    swarmApi.list.mockResolvedValue({ swarms: [completedSwarm] });
    swarmApi.get.mockResolvedValue({ swarm: completedSwarm, members, pendingApprovalCount: 0 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-10", latestSeq: 4, posts: [], hasMore: false });
    swarmApi.resume.mockResolvedValue({
      swarm: { ...completedSwarm, status: "active", objective: "Follow-up pass" },
      resumedSeq: 5,
      standingMembers: ["alpha", "beta"],
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmPanel sessionId="root" visible />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByRole("tab", { name: /Members\s*2/i })).toBeVisible();
    expect(screen.getByText("Reuse 2 standing members")).toBeVisible();

    fireEvent.change(screen.getByLabelText("Follow-up objective"), { target: { value: "Follow-up pass" } });
    fireEvent.click(screen.getByRole("button", { name: "Resume Swarm" }));
    await waitFor(() =>
      expect(swarmApi.resume).toHaveBeenCalledWith(
        expect.objectContaining({ swarmId: "sw-10", objective: "Follow-up pass" }),
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "+ New" }));
    expect(await screen.findByLabelText("Swarm objective")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(await screen.findByText("The team")).toBeVisible();

    const teamStrip = document.querySelector('[data-swarm-team-strip="true"]') as HTMLElement;
    fireEvent.click(within(teamStrip).getByRole("button", { name: "@alpha" }));
    expect(await screen.findByRole("button", { name: "Back to members" })).toBeVisible();

    fireEvent.click(screen.getByRole("tab", { name: "Overview" }));
    fireEvent.click(await screen.findByRole("button", { name: "All" }));
    expect(screen.getByRole("tab", { name: /Members\s*2/i })).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText("STANDING BY")).toBeVisible();
  });

  it("prefers an older active swarm by default, hides + New alongside a live swarm, and syncs dropdown with workspace window re-open", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const store = useAppStore.getState();
    store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "root" } }, false);
    store.openWorkspaceWindow({ kind: "swarm", sessionId: "root" });
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const olderActive: SwarmSummary = {
      ...completedSwarm,
      swarmId: "sw-live-old",
      title: "Older Live",
      status: "active",
      createdAt: 100,
    };
    swarmApi.list.mockResolvedValue({ swarms: [completedSwarm, olderActive] });
    swarmApi.get.mockImplementation(({ swarmId }: { swarmId: string }) =>
      Promise.resolve({
        swarm: swarmId === "sw-live-old" ? olderActive : completedSwarm,
        members: [makeMember("alpha", "working")],
        pendingApprovalCount: 0,
      }),
    );
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-live-old", latestSeq: 4, posts: [], hasMore: false });

    function Harness() {
      const swarmWindow = useAppStore((state) =>
        state.workspaceWindows.find((win) => win.kind === "swarm"),
      );
      return <SwarmPanel sessionId="root" initialSwarmId={swarmWindow?.kind === "swarm" ? swarmWindow.swarmId : undefined} visible />;
    }

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <Harness />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByText("Live")).toBeVisible();
    const switcher = screen.getByRole("combobox", { name: "Select Swarm" });
    expect(switcher).toHaveTextContent("Older Live");
    expect(screen.queryByRole("button", { name: "+ New" })).toBeNull();

    fireEvent.keyDown(switcher, { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "Wave 5" }));
    expect((await screen.findAllByText("Completed")).length).toBeGreaterThan(0);
    expect(screen.queryByRole("button", { name: "+ New" })).toBeNull();

    act(() => {
      useAppStore.getState().openWorkspaceWindow({ kind: "swarm", sessionId: "root", swarmId: "sw-live-old" });
    });
    expect(await screen.findByText("Live")).toBeVisible();
    expect(screen.getByRole("combobox", { name: "Select Swarm" })).toHaveTextContent("Older Live");
  });

  it("disables Confirm until planPreview arrives and leaves dispatch to the host on confirmation", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const pendingNoPlan: SwarmSummary = {
      ...completedSwarm,
      swarmId: "sw-pend",
      status: "pendingConfirmation",
      planConfirmed: false,
      planPreview: null,
    };
    const pendingWithPlan: SwarmSummary = {
      ...pendingNoPlan,
      planPreview: {
        objective: "Write notes",
        successCriteria: ["Files exist"],
        members: [],
        maxConcurrency: 2,
        budget: null,
        costWarning: null,
        rationale: null,
      },
    };
    swarmApi.list.mockResolvedValue({ swarms: [pendingNoPlan] });
    swarmApi.get.mockResolvedValue({ swarm: pendingNoPlan, members: [], pendingApprovalCount: 0 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-pend", latestSeq: 0, posts: [], hasMore: false });
    swarmApi.confirm.mockResolvedValue({ swarm: { ...pendingWithPlan, status: "active", planConfirmed: true } });
    turnsStart.mockResolvedValue({ turnId: "t-1", messageId: "m-1" });

    const { rerender } = render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmPanel sessionId="root" visible />
      </SwarmSource></QueryClientProvider>,
    );

    const confirmBtn = await screen.findByRole("button", { name: "Confirm & start Swarm" });
    expect(confirmBtn).toBeDisabled();

    swarmApi.get.mockResolvedValue({ swarm: pendingWithPlan, members: [], pendingApprovalCount: 0 });
    await queryClient.invalidateQueries();
    rerender(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmPanel sessionId="root" visible />
      </SwarmSource></QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByRole("button", { name: "Confirm & start Swarm" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Confirm & start Swarm" }));
    await waitFor(() => expect(swarmApi.confirm).toHaveBeenCalledWith({ coordinatorSessionId: "root", swarmId: "sw-pend", revision: 1, clientRequestId: expect.stringMatching(/^[0-9a-f-]{36}$/) as unknown }));
    expect(turnsStart).not.toHaveBeenCalled();

  });
});
