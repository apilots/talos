// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { SwarmMembersTab } from "./SwarmMembersTab";
import { SwarmMemberTranscript } from "./SwarmMemberTranscript";

const swarmApi = vi.hoisted(() => ({
  messageMember: vi.fn(),
  switchMemberModel: vi.fn(),
}));

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      swarms: swarmApi,
      models: { list: () => Promise.resolve({ models: [] }) },
      sessions: {
        history: () => Promise.resolve({ data: [], nextCursor: null, lastStableEventId: null }),
        activeTurn: () => Promise.resolve({ activeTurn: null, latestEventId: null, lastCompletedEventSeq: 0 }),
      },
      turns: {
        events: () => new Promise(() => undefined),
        input: vi.fn(),
      },
    }),
}));

afterEach(() => {
  cleanup();
  swarmApi.messageMember.mockReset();
  swarmApi.switchMemberModel.mockReset();
});

const member: AppProtocol.SwarmMemberInfo = {
  swarmId: "sw-1",
  memberName: "web",
  sessionId: "sub-web",
  agentPath: "/root/swarm_1_web",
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

const models: ModelInfo[] = [
  {
    provider: "openai",
    id: "gpt-5",
    name: "GPT-5",
    selection_capabilities: { reasoning: "effort", default_reasoning_effort: "medium" },
  } as ModelInfo,
  {
    provider: "anthropic",
    id: "claude-4",
    name: "Claude 4",
    selection_capabilities: { reasoning: "none", default_reasoning_effort: null },
  } as ModelInfo,
];

describe("SwarmMemberTranscript metadata and inline drawer", () => {
  it("renders metadata pills, jumps to board seq, switches model, and sends direct message", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onJumpToBoardSeq = vi.fn();
    const onSwitchModel = vi.fn();
    const onSendMessage = vi.fn((_msg: string, onDone: () => void) => onDone());

    render(
      <QueryClientProvider client={queryClient}>
        <SwarmMemberTranscript
          computerId="embedded"
          member={member}
          models={models}
          onBack={vi.fn()}
          onJumpToBoardSeq={onJumpToBoardSeq}
          onSendMessage={onSendMessage}
          onSwitchModel={onSwitchModel}
        />
      </QueryClientProvider>,
    );

    expect(screen.getByText("gpt-5")).toBeVisible();
    expect(screen.getByText("…/worktrees/wt-web")).toBeVisible();
    expect(screen.getByText("Landed deadbee")).toBeVisible();
    expect(screen.getByText("Owned: talos-app/web/src/features/swarm/")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Jump to #4" }));
    expect(onJumpToBoardSeq).toHaveBeenCalledWith(4);

    fireEvent.click(screen.getByRole("button", { name: "Actions" }));
    fireEvent.keyDown(screen.getByRole("combobox", { name: "Member model @web" }), { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "Claude 4" }));
    expect(onSwitchModel).toHaveBeenCalledWith({
      modelRef: { provider: "anthropic", id: "claude-4" },
      reasoningEffort: null,
    });

    const input = screen.getByLabelText("Direct message @web");
    fireEvent.change(input, { target: { value: "Verify edge cases" } });
    fireEvent.submit(input.closest("form")!);
    expect(onSendMessage).toHaveBeenCalledWith("Verify edge cases", expect.any(Function));
  });

  it("renders role=alert inside member detail view when inline drawer mutation fails", async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    swarmApi.messageMember.mockRejectedValue(new Error("Member unavailable"));

    render(
      <QueryClientProvider client={queryClient}>
        <SwarmMembersTab
          computerId="embedded"
          inspectedMemberName="web"
          members={[member]}
          onInspectMember={vi.fn()}
          sessionId="sess-1"
          swarmId="sw-1"
        />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Actions" }));
    const input = screen.getByLabelText("Direct message @web");
    fireEvent.change(input, { target: { value: "Ping" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => expect(screen.getByRole("alert")).toBeVisible());
    expect(screen.getByRole("alert")).toHaveTextContent("Member unavailable");
  });
});
