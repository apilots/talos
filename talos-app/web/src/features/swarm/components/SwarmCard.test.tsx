// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { SwarmCard } from "./SwarmCard";

afterEach(async () => {
  cleanup();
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
  it("renders each historical milestone notice from its own snapshot and opens Swarm panel", () => {
    const onOpen = vi.fn();
    render(
      <>
        <SwarmCard
          notice={noticeFixture({ status: "pendingConfirmation", latestSeq: 2, summary: "Plan ready" })}
          onOpenSwarm={onOpen}
        />
        <SwarmCard
          notice={noticeFixture({
            status: "completed",
            planConfirmed: true,
            latestSeq: 12,
            pausedApprovalCount: 0,
            summary: "All checks passed",
          })}
          onOpenSwarm={onOpen}
        />
      </>,
    );

    expect(screen.getByText("Pending confirmation")).toBeVisible();
    expect(screen.getByText("#2")).toBeVisible();
    expect(screen.getByText("Plan ready")).toBeVisible();
    expect(screen.getByText("1 pending approval")).toBeVisible();

    expect(screen.getByText("Completed")).toBeVisible();
    expect(screen.getByText("#12")).toBeVisible();
    expect(screen.getByText("All checks passed")).toBeVisible();

    const openButtons = screen.getAllByRole("button", { name: "Open Swarm →" });
    expect(openButtons).toHaveLength(2);
    fireEvent.click(openButtons[1]);
    expect(onOpen).toHaveBeenCalledWith("sw-1");
  });

  it("localizes milestone status and Open Swarm CTA in zh-CN", async () => {
    render(
      <SwarmCard
        notice={noticeFixture({ status: "active", planConfirmed: true, pausedApprovalCount: 0 })}
        onOpenSwarm={vi.fn()}
      />,
    );

    await act(async () => {
      await i18n.changeLanguage("zh-CN");
    });

    expect(screen.getByText("运行中")).toBeVisible();
    expect(screen.getByRole("button", { name: "打开 Swarm →" })).toBeVisible();
  });
});
