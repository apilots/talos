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
  workspaceDocs: { get: vi.fn((kind: string) => Promise.resolve({ doc: { kind, content: kind === "memory" ? "---\ntype: UserWorkspaceMemory\n---\n# Memory\n<!-- talos:managed -->\nRemembered preference" : "# Identity", exists: true } })), put: vi.fn() },
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));

it("stops the displayed turn even when its successor is already running", async () => {
  const turn = (turnId: string) => ({ activeTurn: { identity: { sessionId: "s1", turnId }, messages: [] } });
  api.sessions.activeTurn.mockResolvedValueOnce(turn("first")).mockResolvedValue(turn("next"));
  const cache = new QueryClient();
  const view = render(<QueryClientProvider client={cache}>
    <AgentDetails active computer={{ displayName: "Local", available: true }} agent={{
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

it("previews the selected Agent memory without editing controls", async () => {
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null });
  const cache = new QueryClient();
  const agentRef = { nodeId: "worker-b", agentId: "reviewer" };
  const view = render(<QueryClientProvider client={cache}>
    <AgentDetails active computer={{ displayName: "Local", available: true }} agent={{
      agentRef, conversationSessionId: "s1", name: "Reviewer", providerKind: "kernel",
      enabled: true, available: true, definitionRevision: 1, system: false, activity: null, metadata: null,
    }} />
  </QueryClientProvider>);
  try {
    const toggle = screen.getByText("Memory").closest("details")!;
    toggle.open = true;
    fireEvent(toggle, new Event("toggle"));
    await screen.findByText("Remembered preference");
    expect(api.workspaceDocs.get).toHaveBeenCalledWith("memory", agentRef);
    expect(toggle.textContent).not.toContain("UserWorkspaceMemory");
    expect(toggle.textContent).not.toContain("talos:managed");
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /edit|save/i })).toBeNull();
    expect(api.workspaceDocs.put).not.toHaveBeenCalled();
  } finally { view.unmount(); cache.clear(); }
});
