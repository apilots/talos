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
  const created = { ...source, summary: { ...source.summary, agentRef: { nodeId: "worker", agentId: "new-agent" } }, definition: { ...source.definition, agentId: "new-agent" } };
  api.agents.create.mockResolvedValue(created);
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
  expect(screen.getByLabelText("Identity")).toHaveProperty("value", mode === "create" ? "" : "# Source identity");
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Reviewer" } });
  if (mode !== "copy") fireEvent.change(screen.getByLabelText("Identity"), { target: { value: "# New identity" } });
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  expect(screen.getByRole("heading", { name: mode === "copy" ? "Source identity" : "New identity" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Edit" }));
  expect(screen.getByLabelText("Identity")).toHaveProperty("value", mode === "copy" ? "# Source identity" : "# New identity");
  fireEvent.click(screen.getByRole("button", { name: mode === "edit" ? "Save" : "Create agent" }));
  await waitFor(() => expect(saved.mock.calls[0]?.[0]).toEqual(mode === "edit" ? source : created));
  expect(api.workspaceDocs.put).toHaveBeenCalledWith("identity", {
    content: mode === "copy" ? "# Source identity" : "# New identity",
    base_version: mode === "edit" ? { mode: "match", version_token: "identity-v1" } : { mode: "must_not_exist" },
  }, { nodeId: "worker", agentId: mode === "edit" ? "source" : "new-agent" });
  cache.clear();
});

it("keeps the confirmed management revision and draft when identity saving fails", async () => {
  const metadata = { agentRef: source.summary.agentRef, avatar: { type: "preset" as const, shape: "orbit" as const, color: "ink" as const }, modelSelection: null, metadataRevision: 2, createdAt: 1, updatedAt: 2 };
  const confirmed = { ...source, summary: { ...source.summary, metadata } };
  api.agents.update.mockResolvedValue(confirmed);
  api.workspaceDocs.get.mockResolvedValue({ doc: { content: "# Source identity", version_token: "identity-v1" } });
  api.workspaceDocs.put.mockRejectedValueOnce(new Error("temporary document failure")).mockResolvedValue({});
  const cache = new QueryClient();
  const saved = vi.fn();
  render(<QueryClientProvider client={cache}><AgentEditorDialog value={source} onSaved={saved} onClose={() => {}} /></QueryClientProvider>);
  await screen.findByDisplayValue("# Source identity");
  fireEvent.change(screen.getByLabelText("Identity"), { target: { value: "# Retained draft" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await screen.findByRole("alert");
  expect(screen.getByLabelText("Identity")).toHaveProperty("value", "# Retained draft");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(saved).toHaveBeenCalled());
  expect(api.agents.update).toHaveBeenNthCalledWith(2, expect.objectContaining({ expectedMetadataRevision: 2 }));
  expect(api.workspaceDocs.put).toHaveBeenNthCalledWith(2, "identity", expect.objectContaining({ content: "# Retained draft" }), source.summary.agentRef);
  cache.clear();
});
