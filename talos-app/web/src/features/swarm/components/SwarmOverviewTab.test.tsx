// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import type { SwarmBoardPost, SwarmSummary } from "../view";
import { SwarmOverviewTab } from "./SwarmOverviewTab";

vi.mock("./SwarmResumeForm", () => ({ SwarmResumeForm: () => <button>Resume</button> }));

afterEach(cleanup);

const swarm: SwarmSummary = {
  swarmId: "team", coordinatorSessionId: "root", revision: 1,
  title: "Team", objective: "Validate changes", status: "active",
  planConfirmed: true, planPreview: null, maxConcurrency: 2, budget: null,
  latestSeq: 3, coordinatorLastReadSeq: 3, createdAt: 1, lastBoardAt: 3, closedAt: null,
};

const summary: SwarmBoardPost = {
  swarmId: "team", seq: 3, sender: "coordinator", recipients: ["all"],
  kind: "summary", outcome: null, replyToSeq: null, body: "Validation results", evidence: null, createdAt: 3,
};

it("offers resume only after termination and requires a summary for the final report", () => {
  const props = { sessionId: "root", members: [], onConfirm: vi.fn(), onCancel: vi.fn() };
  const { rerender } = render(<SwarmOverviewTab {...props} swarm={swarm} boardPosts={[summary]} />);
  expect(screen.queryByText("Resume")).toBeNull();
  expect(screen.queryByText("Final report & evidence")).toBeNull();

  const closed = { ...swarm, status: "cancelled" as const, closedAt: 4 };
  rerender(<SwarmOverviewTab {...props} swarm={closed} boardPosts={[{ ...summary, kind: "cancel" }]} />);
  expect(screen.getByText("Resume")).toBeVisible();
  expect(screen.queryByText("Final report & evidence")).toBeNull();

  rerender(<SwarmOverviewTab {...props} swarm={closed} boardPosts={[summary]} />);
  expect(screen.getByText("Final report & evidence")).toBeVisible();
});
