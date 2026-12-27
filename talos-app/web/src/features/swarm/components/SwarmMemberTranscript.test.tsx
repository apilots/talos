// @vitest-environment jsdom
import type { SwarmMemberInfo } from "../view";
import "@testing-library/jest-dom/vitest";
import { SwarmSource } from "../source";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { SwarmMemberTranscript } from "./SwarmMemberTranscript";

const swarmApi = {
  list: vi.fn(), get: vi.fn(), listBoard: vi.fn(), start: vi.fn(), resume: vi.fn(),
  confirm: vi.fn(), cancel: vi.fn(), messageMember: vi.fn(), switchMemberModel: vi.fn(),
};

const activeTurnApi = vi.hoisted(() => vi.fn());
const turnsInputApi = vi.hoisted(() => vi.fn());

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      models: { list: () => Promise.resolve({ models: [] }) },
      sessions: {
        history: () => Promise.resolve({ data: [], nextCursor: null, lastStableEventId: null }),
        activeTurn: activeTurnApi,
      },
      turns: {
        events: () => new Promise(() => undefined),
        input: turnsInputApi,
      },
    }),
}));

afterEach(() => {
  cleanup();
  swarmApi.messageMember.mockReset();
  swarmApi.switchMemberModel.mockReset();
  activeTurnApi.mockReset();
  turnsInputApi.mockReset();
});

const member: SwarmMemberInfo = {
  swarmId: "sw-1",
  memberId: "web-id",
  revision: 1,
  completed: false,
  memberName: "web",
  sessionId: "sub-web",

  role: "worker",
  workspaceMode: "worktree",
  worktreeCheckoutRoot: "/tmp/worktrees/wt-web",
  worktreeBaseRev: "abc123",
  landedRev: "deadbeef1234",
  ownedPaths: ["talos-app/web/src/features/swarm/"],
  exclusions: [],
  activityState: "waiting",
  pauseReason: null,
  pendingTurnId: null,
  pendingActionId: null,
  modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
  lastReadSeq: 5,
  lastPostSeq: 4,
  createdAt: 1,
  removedAt: null,
};

describe("SwarmMemberTranscript", () => {
  it("renders metadata pills, jumps to board seq, and shows inline drawer mutation error alert", async () => {
    activeTurnApi.mockResolvedValue({ activeTurn: null, latestEventId: null, lastCompletedEventSeq: 0 });
    swarmApi.messageMember.mockRejectedValue(new Error("Member unavailable"));
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onJumpToBoardSeq = vi.fn();

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmMemberTranscript
          computerId="embedded"
          member={member}
          onBack={vi.fn()}
          onJumpToBoardSeq={onJumpToBoardSeq}
          sessionId="sess-1"
        />
      </SwarmSource></QueryClientProvider>,
    );

    expect(screen.getByText("gpt-5")).toBeVisible();
    expect(screen.getByText("…/worktrees/wt-web")).toBeVisible();
    expect(screen.getByText("Landed deadbee")).toBeVisible();
    expect(screen.getByText("Owned: talos-app/web/src/features/swarm/")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Jump to #4" }));
    expect(onJumpToBoardSeq).toHaveBeenCalledWith(4);

    fireEvent.click(screen.getByRole("button", { name: "Actions" }));
    const input = screen.getByLabelText("Direct message @web");
    fireEvent.change(input, { target: { value: "Ping" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => expect(screen.getByRole("alert")).toBeVisible());
    expect(screen.getByRole("alert")).toHaveTextContent("Member unavailable");
  });

  it("renders UserActionPanel from activeTurn pendingInput and submits approval via turns.input", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onApprovalResolved = vi.fn();
    turnsInputApi.mockResolvedValue({});
    activeTurnApi.mockResolvedValue({
      activeTurn: {
        automationInput: null,
        identity: { sessionId: "sub-web", turnId: "turn-7" },
        initialMessageId: "msg-1",
        state: "waitingForInput",
        cancellationRequested: false,
        lastEventId: "ev_1",
        lastEventSeq: 1,
        lastSequence: 1,
        messages: [
          {
            messageId: "msg-assistant-1",
            turnId: "turn-7",
            role: "assistant",
            status: "inProgress",
            createdAt: 1,
            completedAt: null,
            blocks: [
              {
                blockId: "tool-1",
                status: "inProgress",
                startedAt: 1,
                completedAt: null,
                content: {
                  type: "toolCall",
                  data: {
                    callId: "call-1",
                    name: "Bash",
                    arguments: { state: "complete", value: {} },
                    progress: [],
                  },
                },
              },
            ],
          },
        ],
        metrics: {
          modelRounds: 1,
          toolCalls: 1,
          toolSuccesses: 0,
          toolErrors: 0,
          usage: {
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            cache_creation_input_tokens: null,
            cache_read_input_tokens: null,
          },
          context: null,
          durationMs: null,
        },
        notices: [],
        updatedAt: 1,
        pendingInput: {
          type: "userAction",
          action: {
            actionId: "act-9",
            itemId: "tool-1",
            callId: "call-1",
            state: "pending",
            params: {
              type: "sandboxApproval",
              params: {
                toolName: "Bash",
                reason: "riskyCommand",
                presentation: { type: "command", command: "pnpm test", cwd: "/tmp/worktrees/wt-web" },
                availableDecisions: ["allowOnce", "deny"],
              },
            },
          },
        },
      },
      latestEventId: "ev_1",
      lastCompletedEventSeq: 0,
    });

    render(
      <QueryClientProvider client={queryClient}><SwarmSource value={swarmApi}>
        <SwarmMemberTranscript
          computerId="embedded"
          member={{ ...member, activityState: "pausedApproval", pendingTurnId: "turn-7", pendingActionId: "act-9" }}
          onApprovalResolved={onApprovalResolved}
          onBack={vi.fn()}
          sessionId="sess-1"
        />
      </SwarmSource></QueryClientProvider>,
    );

    expect(await screen.findByText("pnpm test")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Allow once" }));

    await waitFor(() =>
      expect(turnsInputApi).toHaveBeenCalledWith({
        identity: { sessionId: "sub-web", turnId: "turn-7" },
        input: {
          type: "userActionResponse",
          actionId: "act-9",
          response: { type: "sandboxApproval", response: "allowOnce" },
        },
        clientRequestId: null,
      }),
    );
    await waitFor(() => expect(onApprovalResolved).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Approval response submitted.")).toBeVisible();
  });
});

it("keeps delegated conversations private without loading a child timeline", () => {
  render(<SwarmMemberTranscript
    sessionId="root"
    computerId="embedded"
    member={{ ...member, sessionId: null }}
    onBack={vi.fn()}
  />);
  expect(screen.getByText(/conversation is private/i)).toBeVisible();
  expect(activeTurnApi).not.toHaveBeenCalled();
});
