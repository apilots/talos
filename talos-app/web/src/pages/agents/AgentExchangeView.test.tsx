// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { AgentExchangeView } from "./AgentExchangeView";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { SystemNotice } from "@/widgets/message-list/SystemNotice";

const activity = vi.hoisted(() => vi.fn());
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ sessions: { activity } }) }));

it("loads only public peer messages on demand and refreshes an open exchange on settlement", async () => {
  const request = { sender: "lead", recipient: "peer", text: "Check the links" };
  activity.mockResolvedValueOnce({ type: "exchange", items: [request] })
    .mockResolvedValue({ type: "exchange", items: [request, { sender: "peer", recipient: "lead", text: "Links verified" }, { sender: "lead", recipient: "second", text: "Check docs" }] });
  const client = new QueryClient();
  const content = (active: boolean) => <QueryClientProvider client={client}>
      <AgentNames.Provider value={new Map([["lead", "Ada"], ["peer", "Linus"], ["second", "Turing"]])}>
        <AgentExchangeView sessionId="primary" agentRef={{ nodeId: "local", agentId: "lead" }} activeRequests={new Map(active ? [["one", true]] : [])}>
          <SystemNotice notice={{ level: "info", content: { type: "primaryOutcome", data: { kind: "handoff", requestId: "one", agentIds: ["peer", "lead"] } } }} />
          <SystemNotice notice={{ level: "info", content: { type: "primaryOutcome", data: { kind: "handoff", requestId: "two", agentIds: ["lead"] } } }} />
        </AgentExchangeView>
      </AgentNames.Provider>
  </QueryClientProvider>;
  const view = render(content(true));
  try {
    expect(activity).not.toHaveBeenCalled();
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Messaged Linus" }));
    await screen.findByText(request.text);
    expect(activity).toHaveBeenCalledWith({ sessionId: "primary", action: { type: "exchange", requestId: "one" } });
    view.rerender(content(false));
    await screen.findByText("Links verified");
    expect(screen.getAllByRole("listitem").map(row => row.textContent)).toEqual(["AdaLinusCheck the links", "LinusAdaLinks verified"]);
    fireEvent.click(screen.getByRole("button", { name: "Turing" }));
    expect(screen.getByText("Check docs")).toBeTruthy();
    expect(screen.queryByText("Links verified")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back to chat" }));
    expect(screen.queryByText("Links verified")).toBeNull();
    expect(screen.getByRole("button", { name: "Messaged Linus" })).toBeTruthy();
  } finally { view.unmount(); client.clear(); }
});
