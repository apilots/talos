// @vitest-environment jsdom
import type { AppProtocol } from "@talos/sdk-core";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AgentTransferDialog } from "./AgentTeamDialogs";

const agents = vi.hoisted(() => ({ list: vi.fn(), handoff: vi.fn(), merge: vi.fn() }));
vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({ agents, agentProviders: { list: () => ({ data: [{ providerKind: "kernel", available: true }] }) } }),
}));
afterEach(cleanup);

const source: AppProtocol.AgentSummary = {
  agentRef: { nodeId: "local", agentId: "one" }, teamId: "team", role: "leader",
  activity: null, conversationSessionId: "s1", name: "Alice", enabled: true,
  providerKind: "kernel", definitionRevision: 1, system: false, available: true, metadata: null,
};
const target = { nodeId: "local", agentId: "two" };

function open(mode: "merge" | "handoff") {
  const onDone = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <AgentTransferDialog source={source} mode={mode} onDone={onDone} onClose={vi.fn()} />
  </QueryClientProvider>);
  return onDone;
}

it("hands leadership to a new member in one request when the leader is alone", async () => {
  agents.list.mockResolvedValue({ data: [source], nextCursor: null });
  agents.handoff.mockResolvedValue({ newLeader: { agentRef: target } });
  const done = open("handoff");
  fireEvent.change(await screen.findByLabelText("Name"), { target: { value: "Bob" } });
  const submit = screen.getByRole("button", { name: "Hand off" });
  await waitFor(() => expect(submit.hasAttribute("disabled")).toBe(false));
  fireEvent.click(submit);
  await waitFor(() => expect(done).toHaveBeenCalledWith(target));
  expect(agents.handoff.mock.calls[0][0]).toMatchObject({
    agentRef: source.agentRef, expectedLeaderRevision: 0,
    newSuccessor: { name: "Bob", providerKind: "kernel" },
  });
});

it("blocks conflicting merges and confirms only the reviewed target", async () => {
  agents.list.mockResolvedValue({ data: [source, { ...source, agentRef: target, name: "Bob", role: "member" }], nextCursor: null });
  const preview = { sourceAgentId: "one", targetAgentId: "two", leaderAgentId: "two", historySessionIds: ["s1"], workCount: 2, routineCount: 1, committed: false };
  agents.merge.mockResolvedValueOnce({ ...preview, conflicts: ["Two unfinished goals"] })
    .mockResolvedValueOnce({ ...preview, conflicts: [] }).mockResolvedValueOnce({ ...preview, committed: true });
  const done = open("merge");
  await screen.findByText("Bob", { selector: "span" });
  fireEvent.click(screen.getByRole("button", { name: "Preview merge" }));
  await screen.findByText("Two unfinished goals");
  expect(screen.getByRole("button", { name: "Confirm merge" }).hasAttribute("disabled")).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Change target" }));
  fireEvent.click(screen.getByRole("button", { name: "Preview merge" }));
  fireEvent.click(await screen.findByRole("button", { name: "Confirm merge" }));
  await waitFor(() => expect(done).toHaveBeenCalledWith(target));
  const request = { agentRef: source.agentRef, expectedMetadataRevision: 0, successorAgentId: "two", expectedSuccessorRevision: 0 };
  expect(agents.merge).toHaveBeenNthCalledWith(2, { ...request, confirm: false });
  expect(agents.merge).toHaveBeenNthCalledWith(3, { ...request, confirm: true });
});
