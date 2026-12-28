// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { AgentExchangeView } from "./AgentExchangeView";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { useAppStore } from "@/shared/store/app-store";
import { SystemNotice } from "@/widgets/message-list/SystemNotice";

const { activity, list } = vi.hoisted(() => ({ activity: vi.fn(), list: vi.fn() }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ sessions: { activity }, agents: { list } }) }));

it("loads only public peer messages on demand and refreshes an open exchange on settlement", async () => {
  const select = vi.fn();
  const peer = { nodeId: "agent-computer", agentId: "peer" };
  const source = { agentRef: { nodeId: peer.nodeId, agentId: "lead" }, name: "Ada", metadata: null, teamId: "team" };
  list.mockResolvedValue({ data: [{ agentRef: { nodeId: peer.nodeId, agentId: "second" }, name: "Turing", teamId: "team" }] });
  const original = useAppStore.getState();
  const request = { sender: "lead", recipient: "peer", text: "Check [the links](https://example.org/)" };
  activity.mockResolvedValueOnce({ type: "exchange", items: [request] })
    .mockResolvedValue({ type: "exchange", items: [request, { sender: "peer", recipient: "lead", text: "**Links verified** [Report](talos-file://report) [Notes](file:///tmp/notes.md) ![Preview](https://example.org/image.png)" }, { sender: "second", recipient: "lead", text: "Check docs" }, { sender: "second", recipient: "lead", text: "See changelog" }] });
  const client = new QueryClient();
  const content = (active: boolean) => <QueryClientProvider client={client}>
      <AgentNames.Provider value={new Map([["lead", "Ada"], ["peer", "Linus"], ["second", "Turing"]])}>
        <AgentExchangeView members={[{ agentRef: peer, metadata: null, name: "Linus", teamId: "team" }]} origin="Talos · Mac" onSelect={select} sessionId="primary" source={source} activeRequests={new Map(active ? [["one", true]] : [])}>
          <SystemNotice occurredAt={new Date(2026, 1, 1, 7, 35).getTime() / 1000} notice={{ level: "info", content: { type: "primaryOutcome", data: { kind: "handoff", requestId: "one", agentIds: ["peer", "lead", "second"] } } }} />
          <SystemNotice notice={{ level: "info", content: { type: "primaryOutcome", data: { kind: "handoff", requestId: "two", agentIds: ["lead"] } } }} />
        </AgentExchangeView>
      </AgentNames.Provider>
  </QueryClientProvider>;
  const view = render(content(true));
  try {
    expect(activity).not.toHaveBeenCalled();
    expect(screen.getAllByRole("button")).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: "Ada → Linus 07:35" }));
    expect((await screen.findByRole("link", { name: "the links" })).getAttribute("href")).toBe("https://example.org/");
    expect(activity).toHaveBeenCalledWith({ sessionId: "primary", action: { type: "exchange", requestId: "one" } });
    view.rerender(content(false));
    expect((await screen.findByText("Links verified")).tagName).toBe("STRONG");
    expect(screen.queryByRole("img")).toBeNull();
    expect(useAppStore.getState().workspaceWindows).toHaveLength(0);
    fireEvent.click(screen.getByRole("link", { name: "Report" }));
    expect(useAppStore.getState().workspaceWindows).toEqual([{ kind: "file", fileId: "report", nodeId: "agent-computer" }]);
    fireEvent.click(screen.getByRole("link", { name: "Notes" }));
    expect(useAppStore.getState().workspaceWindows.at(-1)).toEqual({ kind: "sessionFile", sessionId: "primary", path: "/tmp/notes.md" });
    expect(screen.getAllByRole("listitem").map(row => row.textContent)).toEqual(["AdaCheck the links", "LinusLinks verified Report Notes Preview"]);
    fireEvent.click(screen.getByRole("button", { name: "Chat with Linus" }));
    expect(select).toHaveBeenCalledWith(peer);
    expect(list).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Back to chat" }));
    fireEvent.click(screen.getByRole("button", { name: "Ada → Turing 07:35" }));
    await screen.findByRole("button", { name: "Chat with Turing" });
    expect((await screen.findAllByRole("listitem", { name: "Turing" })).map(row => row.textContent)).toEqual(["TuringCheck docs", "See changelog"]);
    expect(screen.queryByText("Links verified")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back to chat" }));
    expect(screen.queryByText("Links verified")).toBeNull();
    expect(screen.getByRole("button", { name: "Ada → Linus 07:35" })).toBeTruthy();
  } finally { view.unmount(); client.clear(); useAppStore.setState(original); }
});
