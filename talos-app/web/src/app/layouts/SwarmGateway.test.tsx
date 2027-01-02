// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AppProtocol } from "@talos/sdk-browser";
import { SessionSwarmTodoBar, SwarmProvider, useCheckingSwarm } from "@/features/swarm";
import "@/shared/i18n/setup";
import { createQueryWrapper, renderWithQueryClient } from "@/shared/test/query-wrapper";
import { useAppStore } from "@/shared/store/app-store";
import { SwarmMenu } from "./SwarmMenu";
import { SwarmPanel } from "./SwarmPanel";

const api = vi.hoisted(() => ({
  read: vi.fn(), list: vi.fn(), get: vi.fn(), decide: vi.fn(), start: vi.fn(), listBoard: vi.fn(),
}));
vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    capabilities: { read: api.read }, swarm: api,
  }),
}));

const task: AppProtocol.SwarmTaskSnapshot = {
  taskId: "team", objective: "Audit docs", status: "pendingConfirmation", latestSeq: 0,
  plan: {
    members: [{ memberId: "member", name: "docs", role: "worker", responsibility: "Review docs", dependsOn: [] }],
    successCriteria: ["Find broken links"], costWarning: "Review costs",
  },
  revision: { objectiveRevision: 7, planRevision: 3 }, reservations: [], progress: [],
};

function Workspace() {
  const panel = useAppStore(state => state.workspaceWindows.find(win => win.kind === "swarm"));
  return <>
    {useCheckingSwarm() ? null : <span>Access resolved</span>}
    <SwarmMenu sessionId="root" />
    {panel && <SwarmPanel {...panel} />}
  </>;
}
function renderWorkspace() {
  renderWithQueryClient(<SwarmProvider sessionId="root" nodeId="worker"><Workspace /></SwarmProvider>);
}

async function openWorkspace() {
  renderWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: "Swarm overview" }));
  fireEvent.click(await screen.findByRole("button", { name: "Open Swarm panel" }));
}

beforeEach(() => {
  useAppStore.getState().setWorkspaceContext({ scope: "user", context: { kind: "session", sessionId: "root" } }, true);
  api.read.mockResolvedValue({ swarm: true });
  api.list.mockResolvedValue({ tasks: [], enabled: true });
  api.listBoard.mockResolvedValue({ posts: [], latestSeq: 0, hasMore: false });
  api.decide.mockResolvedValue(task);
  api.start.mockResolvedValue(task);
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  useAppStore.setState({ workspaceOwner: null, workspaceSnapshots: {}, workspaceWindows: [], workspaceOpen: false });
});

it("opens the empty remote Session and only submits the objective", async () => {
  api.read.mockResolvedValue({
    relay: true,
    swarm: false,
    computerRoutes: { versions: [1], lanDirectVersions: [1] },
  });
  await openWorkspace();
  fireEvent.change(await screen.findByLabelText("Swarm objective"), { target: { value: "Audit docs" } });
  expect(screen.queryByRole("spinbutton")).toBeNull();
  api.list.mockResolvedValue({ tasks: [task], enabled: true });
  fireEvent.click(screen.getByRole("button", { name: "Start Swarm" }));
  expect(await screen.findByText("Find broken links")).toBeVisible();
  expect(api.start).toHaveBeenCalledExactlyOnceWith({
    sessionId: "root", objective: "Audit docs", clientRequestId: expect.any(String) as unknown,
  });
  expect(screen.queryByRole("tab", { name: "Graph" })).toBeNull();
});

it.each(["confirm", "cancel"])("uses both revisions from the displayed list snapshot for %s", async action => {
  api.list.mockResolvedValue({ enabled: true, tasks: [task] });
  await openWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: action === "confirm" ? "Confirm & start Swarm" : "Cancel Swarm" }));
  expect(api.get).not.toHaveBeenCalled();
  await waitFor(() => expect(api.decide).toHaveBeenCalledExactlyOnceWith({
    sessionId: "root",
    decision: { taskId: "team", action, expectedRevision: task.revision, clientRequestId: expect.any(String) as unknown },
  }));
});

it.each([true, false])("hides controls when access is disabled (server support %s)", async supported => {
  api.read.mockResolvedValue({ swarm: supported });
  api.list.mockResolvedValue({ enabled: false, tasks: [] });
  renderWorkspace();
  await screen.findByText("Access resolved");
  expect(screen.queryByRole("button", { name: "Swarm overview" })).toBeNull();
  expect(api.list).toHaveBeenCalledTimes(supported ? 1 : 0);
});

it("renders the reported member state and plain board without unsupported controls", async () => {
  const finished = { ...task, status: "completed", progress: [{ memberId: "member", state: "completed" }], latestSeq: 1 };
  api.list.mockResolvedValue({ enabled: true, tasks: [finished] });
  api.listBoard.mockResolvedValue({ posts: [{ seq: 1, sender: "docs", body: "Checked links" }], latestSeq: 1, hasMore: false });
  await openWorkspace();
  expect(await screen.findByText("Find broken links")).toBeVisible();
  expect(screen.queryByText("Continue Swarm")).toBeNull();
  fireEvent.click(screen.getByRole("tab", { name: /Members/ }));
  expect(screen.getByText("@docs").closest("article")).toHaveTextContent("Completed");
  expect(screen.queryByRole("button", { name: /transcript/i })).toBeNull();
  fireEvent.click(screen.getByRole("tab", { name: /Board/ }));
  expect(await screen.findByText("Checked links")).toBeVisible();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(api.listBoard).toHaveBeenCalledWith({
    sessionId: "root", taskId: "team", page: { beforeSeq: 2, afterSeq: null, limit: 20 },
  });
});

it("pages from the latest board towards older posts and back using exclusive cursors", async () => {
  const snapshot = { ...task, latestSeq: 21 };
  api.list.mockResolvedValue({ enabled: true, tasks: [snapshot] });
  const first = { seq: 1, sender: "docs", body: "Started" };
  const last = { seq: 21, sender: "docs", body: "Finished" };
  api.listBoard
    .mockResolvedValueOnce({ posts: [last], latestSeq: 21, hasMore: true })
    .mockResolvedValueOnce({ posts: [first], latestSeq: 21, hasMore: false })
    .mockResolvedValueOnce({ posts: [last], latestSeq: 21, hasMore: false });
  await openWorkspace();
  fireEvent.click(await screen.findByRole("tab", { name: /Board/ }));
  await screen.findByText(last.body);
  fireEvent.click(screen.getByRole("button", { name: "Older" }));
  await screen.findByText(first.body);
  expect(api.listBoard).toHaveBeenLastCalledWith({
    sessionId: "root", taskId: task.taskId, page: { afterSeq: null, beforeSeq: last.seq, limit: 20 },
  });
  fireEvent.click(screen.getByRole("button", { name: "Newer" }));
  await screen.findByText(last.body);
  expect(api.listBoard).toHaveBeenLastCalledWith({
    sessionId: "root", taskId: task.taskId, page: { afterSeq: first.seq, beforeSeq: null, limit: 20 },
  });
});

it("drops the previous Computer's checklist while resolving access and hides unrelated Sessions", async () => {
  api.list.mockResolvedValue({ enabled: true, tasks: [task] });
  const checklist = (nodeId: string) => (
    <SwarmProvider sessionId="root" nodeId={nodeId}>
      <SessionSwarmTodoBar sessionId="root" />
      <SwarmMenu sessionId="other" />
      { /* The workspace can still point to the previous Session during a route change. */ }
      <SwarmPanel sessionId="other" />
    </SwarmProvider>
  );
  const { rerender } = renderWithQueryClient(checklist("first"));
  await screen.findByText(task.objective);
  expect(screen.queryByRole("button", { name: "Swarm overview" })).toBeNull();
  expect(api.get).not.toHaveBeenCalled();
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...task, objective: "Review code" }] });
  rerender(checklist("second"));
  expect(screen.queryByText(task.objective)).toBeNull();
  expect(await screen.findByText("Review code")).toBeVisible();
});

it("recovers the task list after a temporary connection failure", async () => {
  api.list.mockRejectedValueOnce(new TypeError("Network unavailable"));
  const client = new QueryClient({ defaultOptions: { queries: { retryDelay: 0 } } });
  render(<SwarmProvider sessionId="root" nodeId="worker"><Workspace /></SwarmProvider>, { wrapper: createQueryWrapper(client) });
  expect(await screen.findByRole("button", { name: "Swarm overview" })).toBeVisible();
  expect(api.list).toHaveBeenCalledTimes(2);
});

it("reuses the request ID on retry after an ambiguous decision failure", async () => {
  api.list.mockResolvedValue({ enabled: true, tasks: [task] });
  api.decide.mockRejectedValueOnce(new Error("Disconnected"));
  await openWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: "Confirm & start Swarm" }));
  await screen.findByRole("alert");
  fireEvent.click(screen.getByRole("button", { name: "Confirm & start Swarm" }));
  await waitFor(() => expect(api.decide).toHaveBeenCalledTimes(2));
  expect(api.decide.mock.calls[1]).toEqual(api.decide.mock.calls[0]);
});

it("retries unconfirmed cleanup in the cancelling state and stops offering actions after cancellation", async () => {
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...task, status: "active" }] });
  api.decide.mockRejectedValueOnce(new Error("Swarm cancellation is pending. Retry this request."));
  await openWorkspace();
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...task, status: "cancelling" }] });
  fireEvent.click(await screen.findByRole("button", { name: "Cancel Swarm" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("Swarm cancellation is pending");
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...task, status: "cancelled" }] });
  fireEvent.click(await screen.findByRole("button", { name: "Retry cancellation" }));
  await screen.findByText("Cancelled");
  expect(api.decide).toHaveBeenCalledTimes(2);
  expect(api.decide.mock.calls[1]).toEqual(api.decide.mock.calls[0]);
  expect(screen.queryByRole("button", { name: /cancel/i })).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
});

it("uses refreshed plan revisions and follows the final board page through the shared list", async () => {
  const client = new QueryClient();
  api.list.mockResolvedValue({ enabled: true, tasks: [task] });
  render(<SwarmProvider sessionId="root" nodeId="worker"><SwarmPanel sessionId="root" /></SwarmProvider>, {
    wrapper: createQueryWrapper(client),
  });
  await screen.findByText("Find broken links");
  const revision = { objectiveRevision: 9, planRevision: 4 };
  const revised = { ...task, revision, plan: { ...task.plan, successCriteria: ["Check links again"] } };
  api.list.mockResolvedValue({ enabled: true, tasks: [revised] });
  await client.invalidateQueries();
  await screen.findByText("Check links again");
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...revised, status: "active", latestSeq: 1 }] });
  fireEvent.click(screen.getByRole("button", { name: "Confirm & start Swarm" }));
  await screen.findByText("Live");
  expect(api.decide).toHaveBeenCalledExactlyOnceWith({
    sessionId: "root",
    decision: { taskId: task.taskId, action: "confirm", expectedRevision: revision, clientRequestId: expect.any(String) as unknown },
  });
  api.listBoard.mockResolvedValue({ posts: [{ seq: 1, sender: "docs", body: "Checking" }], latestSeq: 1, hasMore: false });
  fireEvent.click(screen.getByRole("tab", { name: /Board/ }));
  await screen.findByText("Checking");
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...revised, status: "completed", latestSeq: 2 }] });
  api.listBoard.mockResolvedValue({ posts: [{ seq: 2, sender: "docs", body: "Finished" }], latestSeq: 2, hasMore: false });
  await client.invalidateQueries({ predicate: query => query.queryKey.at(-1) === "list" });
  expect(await screen.findByText("Finished")).toBeVisible();
  expect(api.listBoard).toHaveBeenLastCalledWith({
    sessionId: "root", taskId: task.taskId, page: { beforeSeq: 3, afterSeq: null, limit: 20 },
  });
  expect(api.get).not.toHaveBeenCalled();
});
