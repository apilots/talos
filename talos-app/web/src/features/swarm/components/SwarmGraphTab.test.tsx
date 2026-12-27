// @vitest-environment jsdom
import type { SwarmBoardPost, SwarmMemberInfo, SwarmMemberRole } from "../view";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { SwarmGraphTab } from "./SwarmGraphTab";
import {
  GRAPH_NODE_HEIGHT,
  GRAPH_NODE_WIDTH,
  layoutHiveGraph,
  layoutMentionsGraph,
  type PositionedGraphNode,
} from "../swarmGraphLayout";
import { buildSwarmMentionEdges } from "../swarmPresentation";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("DOMMatrixReadOnly", class { readonly m22 = 1; });
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function makeMember(name: string, role: SwarmMemberRole = "worker"): SwarmMemberInfo {
  return {
    swarmId: "sw-1",
    memberName: name,
    memberId: `id-${name}`,
    revision: 1,
    sessionId: `sub-${name}`,

    role,
    workspaceMode: "worktree",
    worktreeCheckoutRoot: null,
    worktreeBaseRev: null,
    landedRev: null,
    completed: false,
    ownedPaths: [],
    exclusions: [],
    activityState: "working",
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: null,
    lastReadSeq: 1,
    lastPostSeq: 1,
    createdAt: 1,
    removedAt: null,
  };
}

function assertNoOverlap(nodes: ReadonlyArray<PositionedGraphNode>) {
  for (let i = 0; i < nodes.length; i += 1) {
    for (let j = i + 1; j < nodes.length; j += 1) {
      const a = nodes[i];
      const b = nodes[j];
      const overlapX = Math.abs(a.x - b.x) < GRAPH_NODE_WIDTH;
      const overlapY = Math.abs(a.y - b.y) < GRAPH_NODE_HEIGHT;
      expect(overlapX && overlapY, `nodes ${a.id} and ${b.id} overlap`).toBe(false);
    }
  }
}

const posts: SwarmBoardPost[] = [
  {
    swarmId: "sw-1",
    seq: 1,
    sender: "coordinator",
    recipients: ["worker-a"],
    kind: "brief",
    outcome: null,
    replyToSeq: null,
    body: "Start worker-a",
    evidence: null,
    createdAt: 1,
  },
  {
    swarmId: "sw-1",
    seq: 2,
    sender: "worker-a",
    recipients: ["verifier"],
    kind: "handoff",
    outcome: "done",
    replyToSeq: 1,
    body: "Ready",
    evidence: null,
    createdAt: 2,
  },
  {
    swarmId: "sw-1",
    seq: 3,
    sender: "verifier",
    recipients: ["worker-a"],
    kind: "review",
    outcome: "changesRequested",
    replyToSeq: 2,
    body: "Fix edge case",
    evidence: null,
    createdAt: 3,
  },
];

describe("SwarmGraphTab and layout geometry", () => {
  it("labels the actual playback range when older posts are missing", () => {
    const { rerender } = render(<SwarmGraphTab members={[]} posts={posts.slice(1)} hasMore />);
    expect(screen.getByText(/cover posts #2–#3 only/)).toBeVisible();
    rerender(<SwarmGraphTab members={[]} posts={posts} />);
    expect(screen.queryByText(/cover posts/)).toBeNull();
  });

  it("computes non-overlapping Hive and Mentions layouts up to 12 members", () => {
    for (const count of [1, 6, 12]) {
      const team = Array.from({ length: count }, (_, idx) =>
        makeMember(`m-${idx}`, idx % 3 === 0 ? "verifier" : "worker"),
      );
      const hive = layoutHiveGraph(team, "Coordinator", (role) => role);
      assertNoOverlap(hive.nodes);

      const edges = buildSwarmMentionEdges(posts);
      const mentions = layoutMentionsGraph(team, edges, "Coordinator", (role) => role);
      assertNoOverlap(mentions.nodes);
    }
  });

  it("renders @xyflow/react nodes, toggles views, and scrubs playback with Radix Slider & Select", async () => {
    const team = [makeMember("worker-a", "worker"), makeMember("verifier", "verifier")];
    render(<SwarmGraphTab members={team} posts={posts} />);

    expect(screen.getByRole("button", { name: "Hive" })).toHaveAttribute("aria-pressed", "true");
    expect(document.querySelector(".react-flow")).toBeInTheDocument();
    expect(document.querySelector('[data-graph-node="worker-a"]')).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Mentions" }));
    expect(screen.getByRole("button", { name: "Mentions" })).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByRole("button", { name: "Jump to start" }));
    expect(screen.getByText("#1 / #3")).toBeVisible();
    expect(screen.queryByText("Changes requested")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Next step" }));
    expect(screen.getByText("#2 / #3")).toBeVisible();
    expect(screen.getByText("Done")).toBeVisible();

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Playback speed" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "2x" }));

    const scrubber = screen.getByRole("slider", { name: "Board sequence scrubber" });
    scrubber.focus();
    fireEvent.keyDown(scrubber, { key: "Home" });
    expect(screen.getByText("#1 / #3")).toBeVisible();

    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(screen.getByText("#3 / #3")).toBeVisible();
    vi.useRealTimers();

    fireEvent.click(screen.getByRole("button", { name: "Live" }));
    expect(screen.getByText("#3 / #3")).toBeVisible();
    expect(screen.getByText("Changes requested")).toBeVisible();
  });

  it("shows retired members in Hive by default unless Hide inactive is enabled, and supports Mentions toggles", () => {
    const idleMember = { ...makeMember("idle-bob", "worker"), activityState: "waiting" as const };
    const removedMember = { ...makeMember("retired-sam", "worker"), activityState: "removed" as const };
    const team = [makeMember("worker-a", "worker"), makeMember("verifier", "verifier"), idleMember, removedMember];
    const extendedPosts: SwarmBoardPost[] = [
      ...posts,
      {
        swarmId: "sw-1",
        seq: 4,
        sender: "coordinator",
        recipients: ["all"],
        kind: "brief",
        outcome: null,
        replyToSeq: null,
        body: "Sync all members",
        evidence: null,
        createdAt: 4,
      },
    ];

    render(<SwarmGraphTab members={team} posts={extendedPosts} />);
    const retiredInHive = document.querySelector('[data-graph-node="retired-sam"]');
    expect(retiredInHive).toBeInTheDocument();
    expect(retiredInHive).toHaveAttribute("data-retired", "true");

    fireEvent.click(screen.getByRole("button", { name: "Hide inactive" }));
    expect(document.querySelector('[data-graph-node="retired-sam"]')).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Hide inactive" }));

    fireEvent.click(screen.getByRole("button", { name: "Mentions" }));
    expect(screen.getByText("@all · 1")).toBeVisible();
    expect(document.querySelector('[data-graph-node="idle-bob"]')).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Hide inactive" }));
    expect(document.querySelector('[data-graph-node="idle-bob"]')).toBeNull();
    expect(document.querySelector('[data-graph-node="retired-sam"]')).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Expand @all" }));
    expect(screen.queryByText("@all · 1")).toBeNull();
    expect(screen.getAllByText("via @all").length).toBeGreaterThan(0);
  });
});
