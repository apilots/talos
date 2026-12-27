// @vitest-environment jsdom
import type { SwarmBoardPost, SwarmMemberInfo } from "../view";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "../source";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { SwarmBoardTab } from "./SwarmBoardTab";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};



afterEach(async () => {
  cleanup();
  swarmApi.listBoard.mockReset();
  await i18n.changeLanguage("en");
});

const members: SwarmMemberInfo[] = [
  {
    swarmId: "sw-1",
    memberId: "parser-id",
    revision: 1,
    completed: false,
    memberName: "parser",
    sessionId: "sub-1",

    role: "worker",
    workspaceMode: "worktree",
    worktreeCheckoutRoot: "/tmp/wt",
    worktreeBaseRev: "abc",
    landedRev: null,
    ownedPaths: ["src/parser.rs"],
    exclusions: [],
    activityState: "working",
    pauseReason: null,
    pendingTurnId: null,
    pendingActionId: null,
    modelSelection: null,
    lastReadSeq: 2,
    lastPostSeq: 2,
    createdAt: 1,
    removedAt: null,
  },
];

const posts: SwarmBoardPost[] = [
  {
    swarmId: "sw-1",
    seq: 1,
    sender: "coordinator",
    recipients: ["parser"],
    kind: "brief",
    outcome: null,
    replyToSeq: null,
    body: "Implement **lexer** and ping @verifier when ready.",
    evidence: null,
    createdAt: 1700000050,
  },
  {
    swarmId: "sw-1",
    seq: 2,
    sender: "parser",
    recipients: ["verifier"],
    kind: "handoff",
    outcome: "done",
    replyToSeq: 1,
    body: "Implemented lexer token stream; see #1 for brief.",
    evidence: {
      landing: null,
      checks: [{ command: "cargo test -p parser", passed: true, summary: "12 passed" }],
      commitRev: "def123",
      touchedPaths: ["src/parser.rs"],
      skippedChecks: [],
      openBlockers: [],
      totalTokens: 1200,
    },
    createdAt: 1700000100,
  },
];

describe("SwarmBoardTab", () => {
  it("supports filtering, expansion, pagination cursors, and follow toggle", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    swarmApi.listBoard.mockResolvedValue({
      swarmId: "sw-1",
      latestSeq: 35,
      posts: [posts[1]],
      hasMore: true,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmBoardTab sessionId="sess-1" swarmId="sw-1" latestSeq={35} live members={members} />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByRole("button", { name: "#2" })).toBeVisible();
    expect(swarmApi.listBoard).toHaveBeenCalledWith(
      expect.objectContaining({ coordinatorSessionId: "sess-1", swarmId: "sw-1", afterSeq: null, beforeSeq: 36 }),
    );
    expect(screen.getByText("Reply to #1")).toBeVisible();
    expect(screen.getByText("#2–#2 / #35")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Expand details" }));
    expect(screen.getByText("[PASS] cargo test -p parser")).toBeVisible();
    expect(screen.getByText("Touched paths: src/parser.rs")).toBeVisible();

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Sender" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "@parser" }));
    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenLastCalledWith(
        expect.objectContaining({ swarmId: "sw-1", sender: "parser", recipient: null }),
      ),
    );

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Recipient" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "@verifier" }));
    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenLastCalledWith(
        expect.objectContaining({ swarmId: "sw-1", sender: "parser", recipient: "verifier" }),
      ),
    );

    const older = screen.getByRole("button", { name: "Older" });
    await waitFor(() => expect(older).toBeEnabled());
    fireEvent.click(older);
    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenLastCalledWith(
        expect.objectContaining({ beforeSeq: 2, afterSeq: null }),
      ),
    );
    expect(screen.getByRole("button", { name: "Follow" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Jump to latest posts" })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "First" }));
    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenLastCalledWith(
        expect.objectContaining({ afterSeq: 0, beforeSeq: null }),
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "Latest" }));
    await waitFor(() =>
      expect(swarmApi.listBoard).toHaveBeenLastCalledWith(
        expect.objectContaining({ afterSeq: null, beforeSeq: 36 }),
      ),
    );
    expect(screen.getByRole("button", { name: "Following" })).toHaveAttribute("aria-pressed", "true");
  });

  it("supports search, kind filter, Markdown rendering, #seq jump highlight, @member focus, and floating Latest pill", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onFocusMember = vi.fn();
    Element.prototype.scrollIntoView = vi.fn();
    swarmApi.listBoard.mockResolvedValue({
      swarmId: "sw-1",
      latestSeq: 2,
      posts,
      hasMore: false,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmBoardTab
          latestSeq={2}
          live
          members={members}
          onFocusMember={onFocusMember}
          sessionId="sess-1"
          swarmId="sw-1"
        />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByText("lexer")).toBeVisible();
    expect(screen.getByText("lexer").tagName).toBe("STRONG");

    fireEvent.click(screen.getByRole("button", { name: "Reply to #1" }));
    expect(document.querySelector('[data-board-seq="1"]')).toHaveAttribute("data-highlighted", "true");

    fireEvent.click(screen.getByRole("link", { name: "@verifier" }));
    expect(onFocusMember).toHaveBeenCalledWith("verifier");

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Kind" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "Handoff" }));
    expect(screen.queryByRole("button", { name: "#1" })).toBeNull();
    expect(screen.getByRole("button", { name: "#2" })).toBeVisible();

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Kind" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "All kinds" }));
    fireEvent.change(screen.getByLabelText("Search board"), { target: { value: "brief" } });
    expect(screen.getByRole("button", { name: "#1" })).toBeVisible();
    expect(screen.getByRole("button", { name: "#2" })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Following" }));
    const pill = screen.getByRole("button", { name: "Jump to latest posts" });
    expect(pill).toBeVisible();
    fireEvent.click(pill);
    expect(screen.getByRole("button", { name: "Following" })).toHaveAttribute("aria-pressed", "true");
  });

  it("extracts inline #seq tokens into clickable jump chips that highlight the referenced post", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    Element.prototype.scrollIntoView = vi.fn();
    const postsWithRefs: SwarmBoardPost[] = [
      ...posts,
      {
        swarmId: "sw-1",
        seq: 3,
        sender: "verifier",
        recipients: ["parser"],
        kind: "review",
        outcome: "approved",
        replyToSeq: null,
        body: "Reviewed against #1 and #2; ready to land.",
        evidence: null,
        createdAt: 1700000150,
      },
    ];
    swarmApi.listBoard.mockResolvedValue({
      swarmId: "sw-1",
      latestSeq: 3,
      posts: postsWithRefs,
      hasMore: false,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmBoardTab
          jumpRequest={{ seq: 2, nonce: 1 }}
          latestSeq={3}
          live
          members={members}
          sessionId="sess-1"
          swarmId="sw-1"
        />
      </SwarmSource></QueryClientProvider>,
    );

    const jumpChip = await screen.findByRole("button", { name: "Jump to #1" });
    expect(screen.getByRole("button", { name: "Jump to #2" })).toBeVisible();
    await waitFor(() =>
      expect(document.querySelector('[data-board-seq="2"]')).toHaveAttribute("data-highlighted", "true"),
    );
    expect(screen.getByRole("button", { name: "Following" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(jumpChip);
    expect(document.querySelector('[data-board-seq="1"]')).toHaveAttribute("data-highlighted", "true");
  });
});
