// @vitest-environment jsdom
import type { SwarmBoardPost, SwarmMemberInfo, SwarmSummary } from "@/features/swarm";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "@/features/swarm";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { SwarmMenu } from "./SwarmMenu";
import { SwarmPanel } from "./SwarmPanel";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};

const turnsStart = vi.hoisted(() => vi.fn().mockResolvedValue({}));

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      models: { list: () => Promise.resolve({ models: [] }) },
      sessions: {
        get: () =>
          Promise.resolve({
            session: {
              id: "root",
              nodeId: "embedded",
              modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
            },
          }),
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
  turnsStart.mockResolvedValue({});
  useAppStore.setState({ workspaceWindows: [], workspaceActiveKey: null, workspaceOpen: false });
  await i18n.changeLanguage("en");
});

const summary: SwarmSummary = {
  swarmId: "sw-42",
  coordinatorSessionId: "root",
  revision: 1,
  title: "Ship Swarm UI",
  objective: "Build independent Swarm frontend panel",
  status: "active",
  planConfirmed: true,
  planPreview: {
    objective: "Build independent Swarm frontend panel",
    successCriteria: ["Independent from SubagentsPanel", "All tabs verified"],
    members: [
      {
        name: "web",
        role: "worker",
        workspaceMode: "worktree",
        ownedPaths: ["talos-app/web/src/features/swarm/"],
        exclusions: ["SubagentsPanel.tsx"],
        responsibility: "Implement Swarm components",
      },
      {
        name: "verifier",
        role: "verifier",
        workspaceMode: "inherit",
        ownedPaths: [],
        exclusions: [],
        responsibility: "Verify Swarm UI",
      },
    ],
    maxConcurrency: 4,
    costWarning: "Runs 2 parallel sessions.",
  },
  maxConcurrency: 4,
  budget: null,
  latestSeq: 3,
  coordinatorLastReadSeq: 2,
  lastBoardAt: 1700000100,
  createdAt: 1700000000,
  closedAt: null,
};

const pausedMember: SwarmMemberInfo = {
  swarmId: "sw-42",
  memberId: "web-id",
  revision: 1,
  completed: false,
  memberName: "web",
  sessionId: "sub-web",

  role: "worker",
  workspaceMode: "worktree",
  worktreeCheckoutRoot: "/tmp/wt",
  worktreeBaseRev: "abc",
  landedRev: null,
  ownedPaths: ["talos-app/web/src/features/swarm/"],
  exclusions: [],
  activityState: "pausedApproval",
  pauseReason: "Needs permission to run tests",
  pendingTurnId: "turn-7",
  pendingActionId: "act-9",
  modelSelection: null,
  lastReadSeq: 2,
  lastPostSeq: 2,
  createdAt: 1,
  removedAt: null,
};

const posts: SwarmBoardPost[] = [
  {
    swarmId: "sw-42",
    seq: 2,
    sender: "web",
    recipients: ["verifier"],
    kind: "handoff",
    outcome: "done",
    replyToSeq: null,
    body: "Ready for verification",
    evidence: null,
    createdAt: 1700000100,
  },
];

describe("SwarmMenu and SwarmPanel", () => {
  it("opens independent swarm workspace window, shows live pill, tab counts, overview sections, and navigates tabs", async () => {
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    vi.stubGlobal("DOMMatrixReadOnly", class { readonly m22 = 1; });
    const store = useAppStore.getState();
    store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "root" } }, false);
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });

    swarmApi.list.mockResolvedValue({ swarms: [summary] });
    swarmApi.get.mockResolvedValue({ swarm: summary, members: [pausedMember], pendingApprovalCount: 1 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-42", latestSeq: 3, posts, hasMore: false });

    function Harness() {
      const swarmWindow = useAppStore((state) =>
        state.workspaceWindows.find((win) => win.kind === "swarm"),
      );
      return (
        <>
          <SwarmMenu sessionId="root" />
          {swarmWindow ? <SwarmPanel sessionId="root" initialSwarmId={swarmWindow.swarmId} visible /> : null}
        </>
      );
    }

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <Harness />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByLabelText("1 pending approval")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Swarm overview" }));
    fireEvent.click(await screen.findByRole("button", { name: "Open Swarm panel" }));

    expect(useAppStore.getState().workspaceWindows.some((w) => w.kind === "swarm")).toBe(true);
    expect(useAppStore.getState().workspaceWindows.some((w) => w.kind === "subagents")).toBe(false);

    expect(await screen.findByText("1 pending approval across Swarm")).toBeVisible();
    expect(screen.getByText("Live")).toBeVisible();
    expect(screen.getByRole("tab", { name: /Board\s*3/i })).toBeVisible();
    expect(screen.getByRole("tab", { name: /Members\s*1/i })).toBeVisible();
    expect(screen.getByText("Running 0")).toBeVisible();
    expect(await screen.findByText("0 of 2 done")).toBeVisible();
    expect(screen.getByText("Threads")).toBeVisible();
    expect(screen.getByText("Coordination")).toBeVisible();
    expect(screen.getByText("Builders")).toBeVisible();
    expect(screen.getByText("Review & QA")).toBeVisible();
    expect(screen.getByText("Runs 2 parallel sessions.")).toBeVisible();

    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenCalledWith(
        expect.objectContaining({ swarmId: "sw-42", afterSeq: null, beforeSeq: 4, limit: 100 }),
      ),
    );

    fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
    expect(await screen.findByText("Hive & Mentions projection")).toBeVisible();
    expect(await screen.findByText("@verifier")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Resolve" }));
    expect(await screen.findByRole("button", { name: "Back to members" })).toBeVisible();
  });

  it("allows starting a Swarm from empty state", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    swarmApi.list.mockResolvedValue({ swarms: [] });
    swarmApi.start.mockResolvedValue({ swarm: summary });
    swarmApi.get.mockResolvedValue({ swarm: summary, members: [], pendingApprovalCount: 0 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-42", latestSeq: 0, posts: [], hasMore: false });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmPanel sessionId="root" visible />
      </SwarmSource></QueryClientProvider>,
    );

    const input = await screen.findByLabelText("Swarm objective");
    fireEvent.change(input, { target: { value: "Audit auth module" } });
    fireEvent.click(screen.getByRole("button", { name: "Start Swarm" }));

    await waitFor(() =>
      expect(swarmApi.start).toHaveBeenCalledWith(
        expect.objectContaining({
          coordinatorSessionId: "root",
          objective: "Audit auth module",
          maxConcurrency: 4,
        }),
      ),
    );
  });

  it("shows Overview Running section and does not show approvals bar for working members without pendingActionId", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const workingMember: SwarmMemberInfo = {
      ...pausedMember,
      activityState: "working",
      pauseReason: null,
      pendingTurnId: "turn-active-1",
      pendingActionId: null,
    };
    swarmApi.list.mockResolvedValue({ swarms: [summary] });
    swarmApi.get.mockResolvedValue({ swarm: summary, members: [workingMember], pendingApprovalCount: 0 });
    swarmApi.listBoard.mockResolvedValue({ swarmId: "sw-42", latestSeq: 3, posts, hasMore: false });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmPanel sessionId="root" visible />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByText("Running 1")).toBeVisible();
    expect(screen.getByText("Runs 2 parallel sessions.")).toBeVisible();
    expect(screen.queryByText(/pending approval/i)).toBeNull();
  });
});

it("hides Swarm controls without a data source and makes no requests", () => {
  const { container } = render(<><SwarmMenu sessionId="root" /><SwarmPanel sessionId="root" visible /></>);
  expect(container).toBeEmptyDOMElement();
  expect(swarmApi.list).not.toHaveBeenCalled();
});
