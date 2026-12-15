// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { SwarmCard } from "./SwarmCard";

const swarmApi = vi.hoisted(() => ({
  confirm: vi.fn(),
  get: vi.fn(),
}));

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () => Promise.resolve({ swarms: swarmApi }),
}));

afterEach(async () => {
  cleanup();
  swarmApi.confirm.mockReset();
  swarmApi.get.mockReset();
  await i18n.changeLanguage("en");
});

function noticeFixture(overrides: Partial<AppProtocol.SwarmCardNotice> = {}): AppProtocol.SwarmCardNotice {
  return {
    swarmId: "sw-1",
    title: "Parallelize parser",
    objective: "Split lexer and AST work",
    status: "pendingConfirmation",
    planConfirmed: false,
    memberCount: 3,
    workingCount: 0,
    waitingCount: 3,
    pausedApprovalCount: 1,
    latestSeq: 2,
    summary: null,
    ...overrides,
  };
}

describe("SwarmCard", () => {
  it("renders confirmation CTA when pendingConfirmation and confirms plan", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onOpen = vi.fn();
    swarmApi.get.mockRejectedValue(new Error("offline"));
    swarmApi.confirm.mockResolvedValue({
      swarm: {
        swarmId: "sw-1",
        coordinatorSessionId: "sess-1",
        title: "Parallelize parser",
        objective: "Split lexer and AST work",
        status: "active",
        planConfirmed: true,
        planPreview: null,
        maxConcurrency: 4,
        budget: null,
        latestSeq: 2,
        coordinatorLastReadSeq: 2,
        lastBoardAt: null,
        createdAt: 1,
        closedAt: null,
      },
    });

    render(
      <QueryClientProvider client={queryClient}>
        <SwarmCard notice={noticeFixture()} sessionId="sess-1" onOpenSwarm={onOpen} />
      </QueryClientProvider>,
    );

    expect(screen.getByText("Parallelize parser")).toBeVisible();
    expect(screen.getByText("Pending confirmation")).toBeVisible();
    expect(screen.getByText("3 members")).toBeVisible();
    expect(screen.getByText("2 posts")).toBeVisible();
    expect(screen.getByText("1 pending approval")).toBeVisible();
    expect(screen.getByText("#2")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Confirm plan" }));
    await waitFor(() => expect(swarmApi.confirm).toHaveBeenCalledWith({ swarmId: "sw-1" }));

    fireEvent.click(screen.getByRole("button", { name: "Open Swarm" }));
    expect(onOpen).toHaveBeenCalledWith("sw-1");
  });

  it("hides confirmation CTA once confirmed and localizes in zh-CN", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    swarmApi.get.mockRejectedValue(new Error("offline"));
    render(
      <QueryClientProvider client={queryClient}>
        <SwarmCard
          notice={noticeFixture({ status: "active", planConfirmed: true, workingCount: 2, pausedApprovalCount: 0 })}
          sessionId="sess-1"
          onOpenSwarm={vi.fn()}
        />
      </QueryClientProvider>,
    );

    expect(screen.queryByRole("button", { name: "Confirm plan" })).toBeNull();
    expect(screen.getByText("2 working")).toBeVisible();
    expect(screen.getByText("Live")).toBeVisible();

    await act(async () => {
      await i18n.changeLanguage("zh-CN");
    });
    expect(screen.getByText("运行中")).toBeVisible();
    expect(screen.getByRole("button", { name: "打开 Swarm" })).toBeVisible();
  });

  it("updates live status, member counts, and board count from useSwarmDetailQuery", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    swarmApi.get.mockResolvedValue({
      swarm: {
        swarmId: "sw-1",
        coordinatorSessionId: "sess-1",
        title: "Parallelize parser",
        objective: "Split lexer and AST work",
        status: "active",
        planConfirmed: true,
        planPreview: null,
        maxConcurrency: 4,
        budget: null,
        latestSeq: 9,
        coordinatorLastReadSeq: 9,
        lastBoardAt: 100,
        createdAt: 1,
        closedAt: null,
      },
      members: [
        { memberName: "a", activityState: "working" },
        { memberName: "b", activityState: "waiting" },
      ],
      pendingApprovalCount: 0,
    });

    render(
      <QueryClientProvider client={queryClient}>
        <SwarmCard notice={noticeFixture()} sessionId="sess-1" onOpenSwarm={vi.fn()} />
      </QueryClientProvider>,
    );

    expect(await screen.findByText("9 posts")).toBeVisible();
    expect(screen.getByText("2 members")).toBeVisible();
    expect(screen.getByText("1 working")).toBeVisible();
    expect(screen.getByText("1 waiting")).toBeVisible();
    expect(screen.getByText("Live")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Confirm plan" })).toBeNull();
  });
});
