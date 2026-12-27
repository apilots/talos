// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AppProtocol } from "@talos/sdk-browser";
import { SwarmProvider, useCheckingSwarm } from "@/features/swarm";
import "@/shared/i18n/setup";
import { renderWithQueryClient } from "@/shared/test/query-wrapper";
import { useAppStore } from "@/shared/store/app-store";
import { SwarmMenu } from "./SwarmMenu";
import { SwarmPanel } from "./SwarmPanel";

const api = vi.hoisted(() => ({
  read: vi.fn(), list: vi.fn(), get: vi.fn(), decide: vi.fn(), start: vi.fn(), listBoard: vi.fn(),
}));
vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    capabilities: { read: api.read }, swarm: api,
    sessions: { get: () => Promise.resolve({ session: { id: "root", nodeId: "worker" } }) },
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
    {panel && <SwarmPanel sessionId="root" visible />}
  </>;
}
function renderWorkspace() {
  renderWithQueryClient(<SwarmProvider sessionId="root" nodeId="worker"><Workspace /></SwarmProvider>);
}

beforeEach(() => {
  useAppStore.getState().setWorkspaceContext({ scope: "user", context: { kind: "session", sessionId: "root" } }, true);
  api.read.mockResolvedValue({ swarm: true });
  api.list.mockResolvedValue({ tasks: [], enabled: true });
  api.get.mockResolvedValue(task);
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
  api.read.mockResolvedValue({ relay: true, swarm: false });
  renderWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: "Swarm overview" }));
  fireEvent.click(await screen.findByRole("button", { name: "Open Swarm panel" }));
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

it.each(["confirm", "cancel"])("uses both displayed revisions for %s, independent of newer list data", async action => {
  api.list.mockResolvedValue({ enabled: true, tasks: [{ ...task, revision: { objectiveRevision: 8, planRevision: 4 } }] });
  renderWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: "Swarm overview" }));
  fireEvent.click(await screen.findByRole("button", { name: "Open Swarm panel" }));
  fireEvent.click(await screen.findByRole("button", { name: action === "confirm" ? "Confirm & start Swarm" : "Cancel Swarm" }));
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
  api.get.mockResolvedValue(finished);
  api.listBoard.mockResolvedValue({ posts: [{ seq: 1, sender: "docs", body: "Checked links" }], latestSeq: 1, hasMore: false });
  renderWorkspace();
  fireEvent.click(await screen.findByRole("button", { name: "Swarm overview" }));
  fireEvent.click(await screen.findByRole("button", { name: "Open Swarm panel" }));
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
