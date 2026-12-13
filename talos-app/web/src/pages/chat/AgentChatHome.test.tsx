// @vitest-environment jsdom
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";
import "@/shared/i18n/setup";
import "@testing-library/jest-dom/vitest";
import { render, composer, startTurn } from "./ChatHomePage.test-support";
import { AgentChatHome } from "./AgentChatHome";

it("starts the fixed Agent Session with grouped native selections and typed options", async () => {
  composer.real = true;
  const agentRef = { nodeId: "build-worker", agentId: "reviewer" };
  const selection = { modelRef: { provider: "opaque:provider", id: "a" }, reasoningEffort: null, agentOptions: { previousModelOnly: "high" } };
  const choice = (value: string, name: string) => ({ value, name, description: null, group: "Pro", groupId: "pro" });
  composer.catalog.mockReturnValue({
    models: [], agentInput: ["text", "image"], defaultModelSelection: selection,
    agentOptions: [
      { id: "native-model", name: "Model", description: null, category: "model", current: "a", choices: [choice("a", "Alpha"), choice("b:/2", "Beta")] },
      { id: "style", name: "Style", description: null, category: null, current: "auto", choices: [choice("auto", "Auto"), choice("false", "Manual")] },
      { id: "mode", name: "Mode", description: null, category: "mode", current: "safe", choices: [
        choice("safe", "Review"), { ...choice("opaque-elevated", "Unrestricted"), permissionMode: "fullAccess" },
      ] },
      { id: "fast", name: "Fast", description: null, category: null, current: true, choices: [] },
    ],
  });
  render(<MemoryRouter initialEntries={[{ pathname: "/", state: { initialDraft: "Review this change" } }]}>
    <AgentChatHome executionAvailable agent={{ agentRef, activity: null, name: "Reviewer", conversationSessionId: "bot-session",
      enabled: true, available: true, system: false, providerKind: "codex", definitionRevision: 1, metadata: null }} onStarted={vi.fn()} />
  </MemoryRouter>);
  expect(composer.catalog).toHaveBeenCalledWith("build-worker", "reviewer");
  const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
  expect(screen.getByText("Agent managed")).toBeVisible();
  expect(document.querySelector('input[type="file"]')).toHaveAttribute("accept", "image/*");
  click("Alpha");
  click("Model Alpha");
  expect(screen.getByText("Pro")).toBeInTheDocument();
  click("Beta");
  click("Style Auto");
  click("Manual");
  click(/^Fast /);
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  click("Mode Review");
  click("Unrestricted");
  expect(screen.getByRole("button", { name: "Review" })).toHaveAttribute("aria-pressed", "true");
  click("Unrestricted");
  expect(confirm).toHaveBeenCalledTimes(2);
  confirm.mockRestore();
  click("Beta");
  click("Send");
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({
    ...agentRef, sessionId: "bot-session", userPermissionMode: null, modelSelection: {
      modelRef: { provider: "opaque:provider", id: "b:/2" }, reasoningEffort: null, agentOptions: { style: "false", fast: false, mode: "opaque-elevated" },
    },
  })));
});

it("uses a bot's persisted model and fixed conversation without a project or computer switch", async () => {
  const onStarted = vi.fn();
  render(<MemoryRouter initialEntries={[{ pathname: "/agents/build-worker/reviewer", state: { initialDraft: "Review this change" } }]}><AgentChatHome executionAvailable agent={{ activity: null, agentRef: { nodeId: "build-worker", agentId: "reviewer" }, conversationSessionId: "bot-session", name: "Reviewer", enabled: true, available: true, system: false, providerKind: "kernel", definitionRevision: 1, metadata: { agentRef: { nodeId: "build-worker", agentId: "reviewer" }, avatar: { type: "preset", shape: "orbit", color: "ink" }, modelSelection: { modelRef: { provider: "ollama", id: "llama-3.3" }, reasoningEffort: "high" }, metadataRevision: 1, createdAt: 1, updatedAt: 1 } }} onStarted={onStarted} /></MemoryRouter>);
  expect(screen.queryByRole("heading")).not.toBeInTheDocument();
  expect(screen.getByTestId("composer-model")).toHaveTextContent("ollama:llama-3.3");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({ nodeId: "build-worker", agentId: "reviewer", sessionId: "bot-session", modelSelection: { modelRef: { provider: "ollama", id: "llama-3.3" }, reasoningEffort: "high" } })));
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("projectId");
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("currentDirectory");
  expect(onStarted).toHaveBeenCalledWith("bot-session");
});

it("shows fixed Agent access without offering a permission picker", () => {
  composer.real = true;
  composer.catalog.mockReturnValue({
    models: [], agentOptions: [], defaultPermissionMode: "fullAccess", permissionModes: ["fullAccess"],
    defaultModelSelection: { modelRef: { provider: "pi", id: "" }, reasoningEffort: null, agentOptions: {} },
  });
  render(<MemoryRouter><AgentChatHome executionAvailable agent={{
    agentRef: { nodeId: "build-worker", agentId: "pi" }, activity: null, name: "Pi", conversationSessionId: "bot-session",
    enabled: true, available: true, system: false, providerKind: "pi", definitionRevision: 1, metadata: null,
  }} onStarted={vi.fn()} /></MemoryRouter>);
  expect(screen.getByText("Full access")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Full access" })).toBeNull();
});
