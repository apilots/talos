// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, expect, it, vi } from "vitest";
import { AgentEditorDialog } from "./AgentEditorDialog";

const api = vi.hoisted(() => ({ agents: { create: vi.fn(), update: vi.fn() }, workspaceDocs: { get: vi.fn(), put: vi.fn() } }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));
vi.mock("../computers/hooks", () => ({
  useProductScope: () => "test",
  useEnvironmentKey: () => "test",
  useComputers: () => ({ localNode: { nodeId: "worker" }, nodes: [{ nodeId: "worker", displayName: "Worker", available: true }] }),
}));
vi.mock("../chat", () => ({ useModelsQuery: () => ({ data: undefined }) }));
vi.mock("../chat/api", () => ({ generateSessionId: () => "new-agent" }));
vi.mock("../chat/components/ComposerModelPicker", () => ({ ComposerModelPicker: () => null }));
vi.mock("./AgentAvatar", () => ({ AgentAvatar: () => null }));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const source: AppProtocol.PersonalAgentInfo = {
  summary: { agentRef: { nodeId: "worker", agentId: "source" }, name: "Reviewer", enabled: true,
    providerKind: "kernel", available: true, definitionRevision: 3, conversationSessionId: "s1", system: false, activity: null, metadata: null },
  definition: { agentId: "source", name: "Reviewer", enabled: true, description: "", providerKind: "kernel", definitionRevision: 3, conversationSessionId: "s1", system: false },
};

it.each(["create", "edit", "copy"] as const)("%s saves identity through the shared document API", async mode => {
  api.agents.create.mockResolvedValue(source);
  api.agents.update.mockResolvedValue(source);
  api.workspaceDocs.put.mockResolvedValue({});
  api.workspaceDocs.get.mockResolvedValue({ doc: { content: "# Source identity", version_token: "identity-v1" } });
  const cache = new QueryClient();
  cache.setQueryData(["talos", "test", "workspace-doc", {}, "identity"], { content: "# User identity", version_token: "user-v1" });
  const saved = vi.fn();
  render(<QueryClientProvider client={cache}><AgentEditorDialog
    value={mode === "create" ? undefined : source} duplicate={mode === "copy"} onSaved={saved} onClose={() => {}}
  /></QueryClientProvider>);
  if (mode !== "create") await screen.findByDisplayValue("# Source identity");
  expect(screen.getByLabelText("IDENTITY.md")).toHaveProperty("value", mode === "create" ? "" : "# Source identity");
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Reviewer" } });
  if (mode !== "copy") fireEvent.change(screen.getByLabelText("IDENTITY.md"), { target: { value: "# New identity" } });
  fireEvent.click(screen.getByRole("button", { name: mode === "edit" ? "Save" : "Create agent" }));
  await waitFor(() => expect(saved.mock.calls[0]?.[0]).toEqual(source));
  expect(api.workspaceDocs.put).toHaveBeenCalledWith("identity", {
    content: mode === "copy" ? "# Source identity" : "# New identity",
    base_version: mode === "edit" ? { mode: "match", version_token: "identity-v1" } : { mode: "must_not_exist" },
  }, { nodeId: "worker", agentId: mode === "edit" ? "source" : "new-agent" });
  cache.clear();
});
