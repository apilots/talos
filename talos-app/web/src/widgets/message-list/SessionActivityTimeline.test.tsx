// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { AgentSessionActivityEvent } from "@talos/sdk-core";
import { afterEach, expect, it, vi } from "vitest";

import { cancelSessionActivity, getSessionActivity, respondSessionActivity } from "@/features/chat/api";
import { UserActionPanel, useSessionActivityActions, useSessionActivityQuery } from "@/features/chat";
import { chatKeys } from "@/features/chat/hooks/useChatQueries";
import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { SessionActivityTimeline } from "./SessionActivityTimeline";

vi.mock("@/features/chat/api", async importOriginal => ({
  ...await importOriginal<typeof import("@/features/chat/api")>(),
  getSessionActivity: vi.fn(),
  cancelSessionActivity: vi.fn(),
  respondSessionActivity: vi.fn(),
}));

const queries: QueryClient[] = [];
afterEach(async () => {
  cleanup();
  for (const client of queries.splice(0)) client.clear();
  vi.resetAllMocks();
  await i18n.changeLanguage("en");
});

function snapshot(): AgentSessionActivityEvent {
  return {
    cursor: { sessionId: "session", generation: 7, offset: 2 },
    occurredAt: 1,
    activity: {
      foreground: "idle",
      messages: [], messagesTruncated: false,
      connection: "connected", presentation: { plans: [], usage: null, notices: [], compactions: [] },
      pendingActions: [],
      background: [{ type: "terminal", terminalId: "terminal" }],
      tools: [{ toolCallId: "tool", title: "Background search", status: "running", cancellable: true, arguments: null, result: null, references: [], locations: [] }],
      terminals: [{ terminalId: "terminal", command: "sleep 10", cwd: "/workspace", output: Array.from(new TextEncoder().encode("Ready 😀")),
        outputTruncated: true, exitStatus: null, size: { columns: 100, rows: 30 }, cancellable: true }],
      children: [{ sessionId: "child", title: "Research agent", foreground: "idle", backgroundRunning: true, cancellable: false,
        parentSessionId: null, messages: [], messagesTruncated: false, tools: [], terminals: [], background: null, presentation: { plans: [], usage: null, notices: [], compactions: [] } }],
    },
  };
}

function mount(event: AgentSessionActivityEvent | null = snapshot()) {
  vi.mocked(getSessionActivity).mockResolvedValue(event);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  queries.push(client);
  const key = chatKeys.sessionActivity(connectionScope(useAppStore.getState().connection), "session");
  render(<QueryClientProvider client={client}><ConnectedActivity /></QueryClientProvider>);
  return { client, key };
}

function ConnectedActivity() {
  const query = useSessionActivityQuery("session");
  const actions = useSessionActivityActions("session");
  return <SessionActivityTimeline event={query.data} error={query.error} onCancel={actions.cancel} onRespond={actions.respond}
    onRetry={() => { void query.refetch(); }} renderAction={(action, controls) => <UserActionPanel action={action} {...controls} />} />;
}

it("shows background activity independently of a foreground Turn and decodes complete output bytes", async () => {
  mount();
  const panel = await screen.findByRole("region", { name: "Session activity" });
  expect(within(panel).getByText("Background search")).toBeInTheDocument();
  expect(within(panel).getByText("Research agent")).toBeInTheDocument();
  fireEvent.click(screen.getByText("Terminal output"));
  expect(screen.getByText("Ready 😀")).toBeInTheDocument();
  expect(screen.getByText("100 × 30 cells")).toBeInTheDocument();
  expect(screen.getByText("Earlier output was truncated. The most recent bytes are shown.")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Stop Research agent" })).not.toBeInTheDocument();
});

it("keeps cancellation pending after ACK until an authoritative terminal update arrives", async () => {
  let acknowledge: (() => void) | undefined;
  vi.mocked(cancelSessionActivity).mockImplementation(() => new Promise<void>(resolve => { acknowledge = resolve; }));
  const { client, key } = mount();
  const button = await screen.findByRole("button", { name: "Stop sleep 10" });
  fireEvent.click(button);
  expect(await screen.findByRole("status")).toHaveTextContent("Sending cancellation…");
  expect(cancelSessionActivity).toHaveBeenCalledWith({ sessionId: "session", generation: 7, target: { type: "terminal", terminalId: "terminal", scope: { type: "root" } } });
  await act(() => Promise.resolve(acknowledge?.()));
  expect(await screen.findByRole("status")).toHaveTextContent("Cancellation requested");
  expect(button).toBeDisabled();
  expect(screen.queryByText("Cancelled")).not.toBeInTheDocument();

  const exited = snapshot();
  exited.activity.terminals[0].exitStatus = { exitCode: null, signal: "SIGTERM" };
  exited.activity.terminals[0].cancellable = false;
  act(() => { client.setQueryData(key, exited); });
  expect(await screen.findByText("Exited")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Stop sleep 10" })).not.toBeInTheDocument();
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
  fireEvent.click(screen.getByText("Terminal output"));
  expect(screen.getByText("Signal SIGTERM")).toBeInTheDocument();
});

it("isolates cancellation by target and resets requests when the session generation changes", async () => {
  vi.mocked(cancelSessionActivity).mockResolvedValue(undefined);
  const { client, key } = mount();
  fireEvent.click(await screen.findByRole("button", { name: "Stop Background search" }));
  expect(await screen.findByRole("status")).toHaveTextContent("Cancellation requested");
  expect(screen.getByRole("button", { name: "Stop sleep 10" })).toBeEnabled();
  const restarted = snapshot();
  restarted.cursor.generation += 1;
  act(() => { client.setQueryData(key, restarted); });
  await waitFor(() => expect(screen.queryByRole("status")).not.toBeInTheDocument());
  expect(screen.getByRole("button", { name: "Stop Background search" })).toBeEnabled();
});

it("renders authoritative replacement output and removes controls for completed entities", async () => {
  const { client, key } = mount();
  await screen.findByText("sleep 10");
  const completed = snapshot();
  completed.activity.background = [];
  completed.activity.tools[0].status = "completed";
  completed.activity.terminals[0].output = Array.from(new TextEncoder().encode("Replacement"));
  completed.activity.terminals[0].outputTruncated = false;
  completed.activity.terminals[0].exitStatus = { exitCode: "0", signal: null };
  act(() => { client.setQueryData(key, completed); });
  fireEvent.click(screen.getByText("Terminal output"));
  expect(await screen.findByText("Replacement")).toBeInTheDocument();
  expect(screen.queryByText("Ready 😀")).not.toBeInTheDocument();
  expect(screen.getByText("Exit 0")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: /^Stop / })).not.toBeInTheDocument();
});

it("reports cancellation failure and lets the same entity be retried", async () => {
  vi.mocked(cancelSessionActivity).mockRejectedValue(new Error("unavailable"));
  mount();
  const button = await screen.findByRole("button", { name: "Stop sleep 10" });
  fireEvent.click(button);
  await screen.findByRole("alert");
  await waitFor(() => expect(button).toBeEnabled());
  vi.mocked(cancelSessionActivity).mockResolvedValue(undefined);
  fireEvent.click(button);
  expect(await screen.findByRole("status")).toHaveTextContent("Cancellation requested");
});

it("does not use foreground cancellation to stop an idle child's background work", async () => {
  const event = snapshot();
  event.activity.children[0].cancellable = true;
  mount(event);
  await screen.findByText("Research agent");
  expect(screen.queryByRole("button", { name: "Stop Research agent" })).not.toBeInTheDocument();
  expect(cancelSessionActivity).not.toHaveBeenCalled();
});

it("keeps a completed background tool result accessible after the foreground has ended", async () => {
  const event = snapshot();
  event.activity.tools[0] = {
    ...event.activity.tools[0], status: "completed", arguments: { query: "research" },
    result: { callId: "tool", toolName: "Search", metrics: null, isError: false,
      content: [{ type: "text", text: "Completed background research result" }] },
  };
  mount(event);
  fireEvent.click(await screen.findByText("Tool details"));

  expect(screen.getByText("Completed background research result")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Stop Background search" })).not.toBeInTheDocument();
});

it("shows native child messages and cancels a child tool using its own capability and scope", async () => {
  vi.mocked(cancelSessionActivity).mockResolvedValue(undefined);
  const event = snapshot();
  event.activity.children[0].messages = [{ messageId: "child-message", truncated: false, kind: "assistant", blocks: [
    { type: "assistantText", data: { phase: "finalAnswer", text: "Native child answer" } },
  ] }];
  event.activity.children[0].tools = [{ ...event.activity.tools[0], title: "Child search" }];
  mount(event);
  fireEvent.click(await screen.findByText("Agent activity"));
  expect(screen.getByText("Native child answer")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Stop Child search" }));
  await waitFor(() => expect(cancelSessionActivity).toHaveBeenCalledWith({ sessionId: "session", generation: 7,
    target: { type: "toolCall", toolCallId: "tool", scope: { type: "child", sessionId: "child" } } }));
  expect(screen.getByRole("button", { name: "Stop Background search" })).toBeEnabled();
  expect(screen.queryByRole("button", { name: "Stop Research agent" })).not.toBeInTheDocument();
});

it("does not invent activity when the provider has no activity snapshot", async () => {
  mount(null);
  await waitFor(() => expect(getSessionActivity).toHaveBeenCalledWith("session", undefined));
  expect(screen.queryByRole("region", { name: "Session activity" })).not.toBeInTheDocument();
});

it("retains disconnected activity for inspection without offering stale cancellation controls", async () => {
  const event = snapshot();
  event.activity.connection = "disconnected";
  mount(event);

  expect(await screen.findByRole("status")).toHaveTextContent("The external Agent disconnected.");
  expect(screen.getByText("Background search")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: /^Stop / })).not.toBeInTheDocument();
});

it("keeps all root message snapshots folded until explicitly inspected", async () => {
  const event = snapshot();
  event.activity.messages = [{ messageId: "rich", truncated: false, kind: "assistant", blocks: [
    { type: "assistantText", data: { phase: "finalAnswer", text: "Canonical foreground text" } },
    { type: "attachment", data: { fileId: "audio", mimeType: "audio/wav", label: "Agent audio", role: "assistant" } },
    { type: "resourceReference", data: { uri: "https://example.invalid/resource", mimeType: "text/plain", title: "Agent reference", role: "reasoning" } },
  ] }];
  mount(event);
  const disclosure = await screen.findByText("External message snapshots");
  expect(screen.getByText("Canonical foreground text")).not.toBeVisible();
  fireEvent.click(disclosure);
  expect(await screen.findByRole("link", { name: "Agent audio" })).toHaveAttribute("href", "talos-file://audio");
  expect(screen.getByRole("link", { name: "Agent reference" })).toHaveAttribute("href", "https://example.invalid/resource");
  expect(screen.getByText("Assistant")).toBeInTheDocument();
  expect(screen.getByText("Thinking")).toBeInTheDocument();
  expect(screen.getByText("Canonical foreground text")).toBeVisible();
});

it("shows presentation updates when no tools or child agents exist", async () => {
  const event = snapshot();
  event.activity.tools = [];
  event.activity.terminals = [];
  event.activity.children = [];
  event.activity.background = [];
  event.activity.presentation.notices = [{ title: "External notice", description: "Preserve this message", severity: { type: "warning" } }];
  mount(event);

  expect(await screen.findByText("External notice")).toBeInTheDocument();
  expect(screen.getByText("Preserve this message")).toBeInTheDocument();
});

it("responds to concurrent background permissions independently without starting a foreground Turn", async () => {
  vi.mocked(respondSessionActivity).mockResolvedValue(undefined);
  const event = snapshot();
  event.activity.pendingActions = ["first", "second"].map(id => ({
    externalScope: { type: "session", sessionId: "session", toolCallId: `call-${id}` }, actionId: id, callId: `call-${id}`, state: "pending",
    params: { type: "externalPermission", params: {
      title: `Permission ${id}`, description: null, subject: null,
      scope: { type: "session", sessionId: "session", toolCallId: `call-${id}` },
      options: [{ id: "allow", label: "Approve", kind: "allowOnce" }],
    } },
  }));
  mount(event);
  const first = await screen.findByRole("region", { name: "Permission first" });
  const second = screen.getByRole("region", { name: "Permission second" });
  fireEvent.click(within(first).getByRole("button", { name: /Approve/ }));
  await waitFor(() => expect(within(first).getByRole("button", { name: /Approve/ })).toBeDisabled());
  expect(within(second).getByRole("button", { name: /Approve/ })).toBeEnabled();
  fireEvent.click(within(second).getByRole("button", { name: "Cancel permission request" }));
  await waitFor(() => expect(respondSessionActivity).toHaveBeenCalledTimes(2));
  expect(vi.mocked(respondSessionActivity).mock.calls.map(([request]) => request)).toEqual([
    { sessionId: "session", generation: 7, actionId: "first", response: { type: "externalPermission", response: { type: "selectedOption", optionId: "allow" } } },
    { sessionId: "session", generation: 7, actionId: "second", response: { type: "externalPermission", response: { type: "cancelled" } } },
  ]);
});


it.each(["running", "requiresAction"] as const)("requests root foreground cancellation while connected and %s without settling background work", async foreground => {
  vi.mocked(cancelSessionActivity).mockResolvedValue(undefined);
  const event = snapshot();
  event.activity.foreground = foreground;
  const { client, key } = mount(event);
  fireEvent.click(await screen.findByRole("button", { name: "Stop External Agent foreground" }));
  await waitFor(() => expect(cancelSessionActivity).toHaveBeenCalledWith({ sessionId: "session", generation: 7, target: { type: "foreground" } }));
  expect(await screen.findByRole("status")).toHaveTextContent("Cancellation requested");
  expect(screen.getByRole("button", { name: "Stop External Agent foreground" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Stop Background search" })).toBeEnabled();
  expect(screen.getByRole("button", { name: "Stop sleep 10" })).toBeEnabled();
  expect(screen.queryByText("Cancelled")).not.toBeInTheDocument();
  const idle = { ...event, activity: { ...event.activity, foreground: "idle" as const } };
  act(() => { client.setQueryData(key, idle); });
  await waitFor(() => expect(screen.queryByRole("button", { name: "Stop External Agent foreground" })).not.toBeInTheDocument());
  expect(screen.getByText("Background search")).toBeInTheDocument();
});

it("keeps the root foreground cancellation path reachable without entity announcements", async () => {
  const event = snapshot();
  Object.assign(event.activity, { foreground: "running", tools: [], terminals: [], children: [], background: null });
  mount(event);
  expect(await screen.findByRole("button", { name: "Stop External Agent foreground" })).toBeEnabled();
});

it.each([
  ["connected", "idle"], ["connected", "unknown"], ["disconnected", "running"], ["unknown", "running"],
] as const)("omits root foreground cancellation for %s / %s", async (connection, foreground) => {
  const event = snapshot();
  Object.assign(event.activity, { connection, foreground });
  mount(event);
  await screen.findByRole("region", { name: "Session activity" });
  expect(screen.queryByRole("button", { name: "Stop External Agent foreground" })).not.toBeInTheDocument();
});

it("removes root foreground controls when the last connected snapshot cannot be refreshed", async () => {
  const event = snapshot();
  event.activity.foreground = "running";
  const { client, key } = mount(event);
  await screen.findByRole("button", { name: "Stop External Agent foreground" });
  vi.mocked(getSessionActivity).mockRejectedValue(new Error("unavailable"));
  await act(() => client.refetchQueries({ queryKey: key }));
  await screen.findByRole("alert");
  expect(screen.queryByRole("button", { name: "Stop External Agent foreground" })).not.toBeInTheDocument();
});
