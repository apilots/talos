// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { AgentDetails } from "./AgentDetails";

const api = vi.hoisted(() => ({
  sessions: {
    get: () => ({ session: { id: "s1", title: "Review" } }),
    activeTurn: vi.fn(),
    cancel: vi.fn(),
  },
  computers: { read: () => ({ displayName: "Local" }) },
  agents: { providers: () => ({ data: [] }) },
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));

it("stops the displayed turn even when its successor is already running", async () => {
  const turn = (turnId: string) => ({ activeTurn: { identity: { sessionId: "s1", turnId }, messages: [] } });
  api.sessions.activeTurn.mockResolvedValueOnce(turn("first")).mockResolvedValue(turn("next"));
  const cache = new QueryClient();
  const view = render(<QueryClientProvider client={cache}>
    <AgentDetails active agent={{
      agentRef: { agentId: "reviewer", nodeId: "local" }, conversationSessionId: "s1",
      name: "Reviewer", providerKind: "kernel", enabled: true, available: true,
      definitionRevision: 1, system: false, activity: null, metadata: null,
    }} />
  </QueryClientProvider>);
  try {
    fireEvent.click(await screen.findByRole("button", { name: "Stop" }));
    await waitFor(() => expect(api.sessions.cancel).toHaveBeenCalledWith({
      identity: { sessionId: "s1", turnId: "first" },
    }));
  } finally {
    view.unmount();
    cache.clear();
  }
});
