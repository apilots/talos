// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { SwarmGraphTab } from "./SwarmGraphTab";
import {
  GRAPH_NODE_HEIGHT,
  GRAPH_NODE_WIDTH,
  buildCurvedEdgeGeometry,
  layoutHiveGraph,
  layoutMentionsGraph,
  type PositionedGraphNode,
} from "../swarmGraphLayout";
import { buildSwarmMentionEdges } from "../swarmPresentation";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function makeMember(name: string, role: AppProtocol.SwarmMemberRole = "worker"): AppProtocol.SwarmMemberInfo {
  return {
    swarmId: "sw-1",
    memberName: name,
    sessionId: `sub-${name}`,
    agentPath: `/root/${name}`,
    role,
    workspaceMode: "worktree",
    worktreeCheckoutRoot: null,
    worktreeBaseRev: null,
    landedRev: null,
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

const posts: AppProtocol.SwarmBoardPost[] = [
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

    const forward = buildCurvedEdgeGeometry({ x: 100, y: 100 }, { x: 320, y: 220 }, true);
    const reverse = buildCurvedEdgeGeometry({ x: 320, y: 220 }, { x: 100, y: 100 }, true);
    expect(forward.path).toContain("Q ");
    expect(forward.labelX).not.toBe(reverse.labelX);
  });

  it("toggles Hive/Mentions views, renders curved arrows, and scrubs seq timeline", () => {
    vi.useFakeTimers();
    const team = [makeMember("worker-a", "worker"), makeMember("verifier", "verifier")];
    render(<SwarmGraphTab members={team} posts={posts} />);

    expect(screen.getByRole("button", { name: "Hive" })).toHaveAttribute("aria-pressed", "true");
    expect(document.querySelectorAll("svg marker")).toHaveLength(3);
    expect(document.querySelector('[data-graph-edge="verifier->worker-a"] path')).toHaveAttribute("stroke-dasharray", "5 3");

    fireEvent.click(screen.getByRole("button", { name: "Mentions" }));
    expect(screen.getByRole("button", { name: "Mentions" })).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByRole("button", { name: "Jump to start" }));
    expect(screen.getByText("#1 / #3")).toBeVisible();
    expect(document.querySelector('[data-graph-edge="verifier->worker-a"]')).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Next step" }));
    expect(screen.getByText("#2 / #3")).toBeVisible();
    expect(document.querySelector('[data-graph-edge="worker-a->verifier"]')).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Playback speed"), { target: { value: "2" } });
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(screen.getByText("#3 / #3")).toBeVisible();

    fireEvent.change(screen.getByLabelText("Board sequence scrubber"), { target: { value: "1" } });
    expect(screen.getByText("#1 / #3")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Live" }));
    expect(screen.getByText("#3 / #3")).toBeVisible();
    expect(document.querySelector('[data-graph-edge="verifier->worker-a"]')).toBeInTheDocument();
  });

  it("supports Hide inactive and Expand @all toggles with scaled stroke width and dashed via @all edges", () => {
    const idleMember = { ...makeMember("idle-bob", "worker"), activityState: "waiting" as const };
    const removedMember = { ...makeMember("retired-sam", "worker"), activityState: "removed" as const };
    const team = [makeMember("worker-a", "worker"), makeMember("verifier", "verifier"), idleMember, removedMember];
    const extendedPosts: AppProtocol.SwarmBoardPost[] = [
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
      {
        swarmId: "sw-1",
        seq: 5,
        sender: "worker-a",
        recipients: ["verifier"],
        kind: "handoff",
        outcome: "done",
        replyToSeq: null,
        body: "Second handoff",
        evidence: null,
        createdAt: 5,
      },
    ];

    render(<SwarmGraphTab members={team} posts={extendedPosts} />);
    fireEvent.click(screen.getByRole("button", { name: "Mentions" }));

    expect(screen.getByText("@all · 1")).toBeVisible();
    expect(document.querySelector('[data-graph-node="idle-bob"]')).toBeInTheDocument();
    expect(document.querySelector('[data-via-all="true"]')).toBeNull();

    const heavyWidth = Number(
      document.querySelector('[data-graph-edge="worker-a->verifier"] path')?.getAttribute("stroke-width"),
    );
    const singleWidth = Number(
      document.querySelector('[data-graph-edge="coordinator->worker-a"] path')?.getAttribute("stroke-width"),
    );
    expect(heavyWidth).toBeGreaterThan(singleWidth);

    fireEvent.click(screen.getByRole("button", { name: "Hide inactive" }));
    expect(document.querySelector('[data-graph-node="idle-bob"]')).toBeNull();
    expect(document.querySelector('[data-graph-node="retired-sam"]')).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Expand @all" }));
    expect(screen.queryByText("@all · 1")).toBeNull();
    expect(document.querySelector('[data-graph-edge="coordinator->verifier"][data-via-all="true"] path')).toHaveAttribute(
      "stroke-dasharray",
      "5 3",
    );
    expect(screen.getAllByText("via @all").length).toBeGreaterThan(0);
  });
});
