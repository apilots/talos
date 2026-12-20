// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AgentEditorDialog } from "./AgentEditorDialog";

const api = vi.hoisted(() => ({ files: { upload: vi.fn(), content: vi.fn() }, agents: { create: vi.fn(), update: vi.fn() }, agentProviders: { list: vi.fn() }, workspaceDocs: { get: vi.fn(), put: vi.fn() } }));
const getClient = vi.hoisted(() => vi.fn(() => api));
const models = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: getClient }));
vi.mock("../computers/hooks", () => ({
  useProductScope: () => "test",
  useEnvironmentKey: () => "test",
  useComputers: () => ({ localNode: { nodeId: "worker" }, nodes: [{ nodeId: "worker", displayName: "Worker", available: true }] }),
}));
vi.mock("../chat", () => ({ useModelsQuery: models.query }));
vi.mock("../chat/api", () => ({ generateSessionId: () => "new-agent" }));


beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  api.agentProviders.list.mockResolvedValue({ data: [
    { providerKind: "kernel", available: true }, { providerKind: "codex", available: true },
    { providerKind: "antigravity", available: false }, { providerKind: "pi", available: false }, { providerKind: "claude", available: false },
  ] });
  models.query.mockReturnValue({ data: undefined });
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const source: AppProtocol.PersonalAgentInfo = {
  summary: { agentRef: { nodeId: "worker", agentId: "source" }, name: "Reviewer", enabled: true,
    providerKind: "kernel", available: true, definitionRevision: 3, conversationSessionId: "s1", system: false, activity: null, metadata: null },
  definition: { agentId: "source", name: "Reviewer", enabled: true, description: "", providerKind: "kernel", definitionRevision: 3, conversationSessionId: "s1", system: false },
};

it("uses Worker availability for Provider options and clears the old model when switching", async () => {
  const scroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  Element.prototype.scrollIntoView = vi.fn();
  const modelSelection = { modelRef: { provider: "openai", id: "old-model" }, reasoningEffort: "high" as const };
  models.query.mockReturnValue({ data: { models: [{ provider: "openai", id: "old-model", name: "Existing" }], defaultModelSelection: modelSelection } });
  const original = { ...source, summary: { ...source.summary, metadata: {
    agentRef: source.summary.agentRef, avatar: { type: "preset" as const, shape: "orbit" as const, color: "ink" as const },
    modelSelection, metadataRevision: 1, createdAt: 1, updatedAt: 1,
  } } };
  api.workspaceDocs.get.mockResolvedValue({ doc: { content: "# Identity", version_token: "v1" } });
  api.workspaceDocs.put.mockResolvedValue({});
  api.agents.create.mockResolvedValue(source);
  const cache = new QueryClient();
  try {
    render(<QueryClientProvider client={cache}><AgentEditorDialog value={original} duplicate onSaved={() => {}} onClose={() => {}} /></QueryClientProvider>);
    await screen.findByDisplayValue("# Identity");
    expect(screen.getByRole("button", { name: /Existing/ })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("combobox", { name: "Agent Provider" }), { key: "ArrowDown" });
    const codex = await screen.findByRole("option", { name: "Codex" });
    expect(codex.getAttribute("aria-disabled")).not.toBe("true");
    expect(screen.getByRole("option", { name: "Antigravity" }).getAttribute("aria-disabled")).toBe("true");
    models.query.mockReturnValue({ data: undefined });
    fireEvent.click(codex);
    expect(screen.getByRole("button", { name: "Provider default" })).toHaveProperty("disabled", true);
    expect(models.query).toHaveBeenLastCalledWith("worker", undefined, "codex");
    fireEvent.click(screen.getByRole("button", { name: "Create agent" }));
    await waitFor(() => expect(api.agents.create).toHaveBeenCalledWith(expect.objectContaining({ providerKind: "codex", modelSelection: null })));
  } finally {
    cleanup();
    cache.clear();
    if (scroll) Object.defineProperty(Element.prototype, "scrollIntoView", scroll);
    else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  }
});

it("edits the default model without changing the bound Provider", async () => {
  const original: AppProtocol.PersonalAgentInfo = {
    ...source, summary: { ...source.summary, providerKind: "codex" }, definition: { ...source.definition, providerKind: "codex" },
  };
  const selection = { modelRef: { provider: "fixture", id: "a" }, reasoningEffort: null, agentOptions: {} };
  models.query.mockReturnValue({ data: { models: ["Alpha", "Beta"].map(name => ({
    id: name[0].toLowerCase(), name, provider: "fixture", selection_capabilities: { reasoning: "none" },
  })), defaultModelSelection: selection } });
  api.workspaceDocs.get.mockResolvedValue({ doc: { content: "# Identity", version_token: "v1" } });
  api.agents.update.mockResolvedValue(original);
  const cache = new QueryClient();
  render(<QueryClientProvider client={cache}><AgentEditorDialog value={original} onSaved={() => {}} onClose={() => {}} /></QueryClientProvider>);
  await screen.findByDisplayValue("# Identity");
  await waitFor(() => expect(models.query).toHaveBeenCalledWith("worker", "source", undefined));
  fireEvent.click(screen.getByRole("button", { name: /Alpha/ }));
  fireEvent.click(screen.getByRole("button", { name: /^Select model:/ }));
  fireEvent.click(screen.getByRole("button", { name: "Beta" }));
  fireEvent.click(screen.getByRole("button", { name: /^Beta ·/ }));
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(api.agents.update).toHaveBeenCalledWith(expect.objectContaining({
    modelSelection: { ...selection, modelRef: { provider: "fixture", id: "b" } },
  })));
  cache.clear();
});

it("edits an unavailable Provider definition without changing its binding", async () => {
  api.agentProviders.list.mockResolvedValue({ data: [{ providerKind: "kernel", available: true }, { providerKind: "codex", available: false }] });
  api.workspaceDocs.get.mockResolvedValue({ doc: { content: "# Identity", version_token: "v1" } });
  const original: AppProtocol.PersonalAgentInfo = {
    ...source, summary: { ...source.summary, providerKind: "codex", available: false }, definition: { ...source.definition, providerKind: "codex" },
  };
  api.agents.update.mockResolvedValue(original);
  const cache = new QueryClient();
  render(<QueryClientProvider client={cache}><AgentEditorDialog value={original} onSaved={() => {}} onClose={() => {}} /></QueryClientProvider>);
  await screen.findByDisplayValue("# Identity");
  await waitFor(() => expect(api.agentProviders.list).toHaveBeenCalledWith({ nodeId: "worker" }));
  const provider = screen.getByRole("combobox", { name: "Agent Provider" });
  expect(provider.textContent).toBe("Codex");
  expect(provider).toHaveProperty("disabled", true);
  expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", false);
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Maintainer" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(api.agents.update).toHaveBeenCalledWith(expect.objectContaining({ name: "Maintainer", expectedDefinitionRevision: 3 })));
  cache.clear();
});

it.each(["create", "edit", "copy"] as const)("%s saves identity through the shared document API", async mode => {
  models.query.mockReturnValue({ data: {
    models: [{ provider: "fixture", id: "a", name: "Inherited", selection_capabilities: { reasoning: "none" } }],
    defaultModelSelection: { modelRef: { provider: "fixture", id: "a" }, reasoningEffort: null },
  } });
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
  await waitFor(() => expect(screen.getByRole("button", { name: mode === "edit" ? "Save" : "Create agent" })).toHaveProperty("disabled", false));
  fireEvent.click(screen.getByRole("button", { name: mode === "edit" ? "Save" : "Create agent" }));
  await waitFor(() => expect(saved.mock.calls[0]?.[0]).toEqual(mode === "edit" ? source : created));
  expect(mode === "edit" ? api.agents.update : api.agents.create).toHaveBeenCalledWith(expect.objectContaining({ modelSelection: null }));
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
  expect(getClient).toHaveBeenCalledWith({ service: "server" });
  expect(getClient).toHaveBeenCalledWith({ nodeId: "worker" });
  cache.clear();
});

it("uploads and reads a new agent's avatar on its Computer before a session exists", async () => {
  api.files.upload.mockResolvedValue({ file: { fileId: "avatar" } });
  api.files.content.mockRejectedValue(new Error("offline"));
  render(<QueryClientProvider client={new QueryClient()}><AgentEditorDialog initialNodeId="worker" onSaved={() => {}} onClose={() => {}} /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Choose avatar" }));
  fireEvent.click(screen.getByRole("tab", { name: "Upload" }));
  getClient.mockClear();
  fireEvent.change(screen.getByLabelText("Drop image or browse", { selector: "input" }), {
    target: { files: [new File(["image"], "avatar.png", { type: "image/png" })] },
  });
  await waitFor(() => expect(api.files.content).toHaveBeenCalledWith({ fileId: "avatar" }));
  expect(getClient).toHaveBeenNthCalledWith(1, { service: "files", nodeId: "worker" });
  expect(getClient).toHaveBeenNthCalledWith(2, { service: "files", nodeId: "worker" });
  expect(api.files.content).toHaveBeenCalledTimes(1);
});
