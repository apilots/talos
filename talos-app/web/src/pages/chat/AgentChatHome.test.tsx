// @vitest-environment jsdom
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";
import "@/shared/i18n/setup";
import "@testing-library/jest-dom/vitest";
import { render, composer, startTurn } from "./ChatHomePage.test-support";
import { AgentChatHome } from "./AgentChatHome";

it("starts a fixed Agent conversation with Talos model and permission controls", async () => {
  composer.real = true;
  const agentRef = { nodeId: "build-computer", agentId: "reviewer" };
  const selection = { modelRef: { provider: "fixture", id: "a" }, reasoningEffort: null, agentOptions: {} };
  composer.catalog.mockReturnValue({
    models: ["Alpha", "Beta"].map((name): import("@talos/sdk-browser").ModelInfo => ({
      provider: "fixture", id: name[0].toLowerCase(), name,
      request_parameters: {}, context_window: 8192, reasoning: false, reasoning_effort: "light",
      speed: "standard", input: ["text"], cost: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
      selection_capabilities: { reasoning: "none", default_reasoning_effort: null, reasoning_efforts: [], fast: false, default_fast: false },
    })),
    defaultModelSelection: selection,
    defaultPermissionMode: "askForApproval",
    permissionModes: ["askForApproval", "approveForMe"],
  });
  render(<MemoryRouter initialEntries={[{ pathname: "/", state: { initialDraft: "Review this change" } }]}>
    <AgentChatHome executionAvailable agent={{ agentRef, activity: null, name: "Reviewer", conversationSessionId: "bot-session",
      enabled: true, available: true, system: false, providerKind: "codex", definitionRevision: 1, metadata: null }} onStarted={vi.fn()} />
  </MemoryRouter>);
  expect(composer.catalog).toHaveBeenCalledWith("build-computer", "reviewer", undefined);
  const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
  click(/Alpha/);
  click(/^Select model:/);
  click("Beta");
  click(/^Beta ·/);
  click("Default · Ask for approval");
  expect(screen.getByRole("button", { name: /^Full access/ })).toBeDisabled();
  click(/^Approve for me/);
  click("Send");
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({
    nodeId: "build-computer", sessionId: "bot-session", userPermissionMode: "approveForMe", modelSelection: {
      ...selection, modelRef: { provider: "fixture", id: "b" },
    },
  })));
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("agentId");
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("providerKind");
});

it("uses a bot's persisted model and fixed conversation without a project or computer switch", async () => {
  const onStarted = vi.fn();
  render(<MemoryRouter initialEntries={[{ pathname: "/agents/build-computer/reviewer", state: { initialDraft: "Review this change" } }]}><AgentChatHome executionAvailable agent={{ activity: null, agentRef: { nodeId: "build-computer", agentId: "reviewer" }, conversationSessionId: "bot-session", name: "Reviewer", enabled: true, available: true, system: false, providerKind: "kernel", definitionRevision: 1, metadata: { agentRef: { nodeId: "build-computer", agentId: "reviewer" }, avatar: { type: "preset", shape: "orbit", color: "ink" }, modelSelection: { modelRef: { provider: "ollama", id: "llama-3.3" }, reasoningEffort: "high" }, metadataRevision: 1, createdAt: 1, updatedAt: 1 } }} onStarted={onStarted} /></MemoryRouter>);
  expect(screen.queryByRole("heading")).not.toBeInTheDocument();
  expect(screen.getByTestId("composer-model")).toHaveTextContent("ollama:llama-3.3");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({ nodeId: "build-computer", sessionId: "bot-session", modelSelection: { modelRef: { provider: "ollama", id: "llama-3.3" }, reasoningEffort: "high" } })));
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("agentId");
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("providerKind");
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
  const { container } = render(<MemoryRouter><AgentChatHome executionAvailable agent={{
    agentRef: { nodeId: "build-computer", agentId: "pi" }, activity: null, name: "Pi", conversationSessionId: "bot-session",
    enabled: true, available: true, system: false, providerKind: "pi", definitionRevision: 1, metadata: null,
  }} onStarted={vi.fn()} /></MemoryRouter>);
  expect(screen.getByText("Full access")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Full access" })).toBeNull();
  const emptyRoot = container.querySelector(".agent-chat-empty");
  expect(emptyRoot).toHaveClass("sm:px-5");
  expect(emptyRoot).not.toHaveClass("pl-5");
  expect(emptyRoot?.firstElementChild).toHaveClass("mx-auto", "w-full", "max-w-[920px]", "px-4", "sm:px-7");
});
