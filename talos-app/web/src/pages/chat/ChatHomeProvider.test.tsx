// @vitest-environment jsdom
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { it, expect, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";
import "@/shared/i18n/setup";
import "@testing-library/jest-dom/vitest";
import { setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { composer, render, startTurn } from "./ChatHomePage.test-support";
import { ChatHomePage } from "./ChatHomePage";
import type { StartTurnRequest } from "@talos/sdk-browser";

function renderProviderComposer(modelsList = vi.fn().mockResolvedValue({ models: [] })) {
  composer.real = true;
  setTalosClientFactory(() => ({
    agentProviders: { list: vi.fn().mockResolvedValue({ data: [
      { providerKind: "kernel", available: true },
      { providerKind: "codex", available: true },
      { providerKind: "claude", available: false },
    ] }) },
    models: { list: modelsList },
    turns: { start: startTurn },
    fs: { gitCheckout: vi.fn().mockResolvedValue({ checkout: null }) },
    automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  }) as unknown as TalosWebClient);
  return {
    modelsList,
    ...render(<MemoryRouter initialEntries={[{ pathname: "/", state: { initialDraft: "Hello" } }]}>
      <ChatHomePage />
    </MemoryRouter>),
  };
}

it("selects an external Agent Provider at creation and loads that route's model catalog", async () => {
  let catalogReady = false;
  composer.catalog.mockImplementation((_nodeId, _agentId, providerKind) => providerKind === "codex" ? (
    catalogReady ? {
      defaultModelSelection: { modelRef: { provider: "codex", id: "codex-model" }, reasoningEffort: null, agentOptions: {} },
      models: [],
    } : null
  ) : undefined);
  const { modelsList, unmount } = renderProviderComposer();
  const picker = screen.getByRole("combobox", { name: "Agent Provider" });
  expect(picker).toHaveTextContent("Talos");
  await waitFor(() => expect(picker).toBeEnabled());
  const scroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  Element.prototype.scrollIntoView = vi.fn();
  try {
    fireEvent.keyDown(picker, { key: "ArrowDown" });
    expect(screen.queryByRole("option", { name: "Claude Code" })).toBeNull();
    fireEvent.click(await screen.findByRole("option", { name: "Codex" }));
  } finally {
    if (scroll) Object.defineProperty(Element.prototype, "scrollIntoView", scroll);
    else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  }
  await waitFor(() => expect(composer.catalog).toHaveBeenCalledWith("local", undefined, "codex"));
  const editor = screen.getByRole("textbox");
  const send = screen.getByRole("button", { name: "Send" });
  expect(send).toBeDisabled();
  expect(editor).toBeEnabled();
  fireEvent.change(editor, { target: { value: "Draft while loading" } });
  fireEvent.keyDown(editor, { key: "Enter" });
  expect(startTurn).not.toHaveBeenCalled();

  catalogReady = true;
  fireEvent.change(editor, { target: { value: "Ready to send" } });
  expect(send).toBeEnabled();
  fireEvent.click(send);
  await waitFor(() => expect(startTurn).toHaveBeenCalledWith(expect.objectContaining({
    nodeId: "local", providerKind: "codex", modelSelection: null,
  })));
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("agentId");
  unmount();
  expect(modelsList).not.toHaveBeenCalledWith(expect.objectContaining({ prewarm: "leave" }));
});

it("drops the external route when switching the new draft back to Talos", async () => {
  const { modelsList } = renderProviderComposer();
  const picker = screen.getByRole("combobox", { name: "Agent Provider" });
  await waitFor(() => expect(picker).toBeEnabled());
  const scroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  Element.prototype.scrollIntoView = vi.fn();
  try {
    fireEvent.keyDown(picker, { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "Codex" }));
    await waitFor(() => expect(composer.catalog).toHaveBeenLastCalledWith("local", undefined, "codex"));
    fireEvent.keyDown(picker, { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name: "Talos" }));
  } finally {
    if (scroll) Object.defineProperty(Element.prototype, "scrollIntoView", scroll);
    else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  }
  expect(composer.catalog).toHaveBeenLastCalledWith("local", undefined, "kernel");
  await waitFor(() => expect(modelsList).toHaveBeenCalledWith(expect.objectContaining({ prewarm: "leave" })));
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(startTurn).toHaveBeenCalledOnce());
  expect(startTurn.mock.calls[0]?.[0]).toMatchObject({ providerKind: "kernel", modelSelection: null });
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("agentId");
  expect((startTurn.mock.calls[0]?.[0] as StartTurnRequest | undefined)?.userPermissionMode).toBeNull();
});

it("reports provider discovery failure without blocking the default Talos draft", async () => {
  composer.real = true;
  setTalosClientFactory(() => ({
    agentProviders: { list: vi.fn().mockRejectedValue(new Error("Provider inventory offline")) },
    turns: { start: startTurn },
    fs: { gitCheckout: vi.fn().mockResolvedValue({ checkout: null }) },
    automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  }) as unknown as TalosWebClient);
  render(<MemoryRouter initialEntries={[{ pathname: "/", state: { initialDraft: "Hello" } }]}>
    <ChatHomePage />
  </MemoryRouter>);
  expect(await screen.findByRole("alert")).toHaveTextContent("Provider inventory offline");
  expect(screen.getByRole("combobox", { name: "Agent Provider" })).toBeDisabled();
  expect(screen.getByRole("textbox")).toBeEnabled();
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(startTurn).toHaveBeenCalledOnce());
  expect(startTurn.mock.calls[0]?.[0]).toMatchObject({ providerKind: "kernel" });
  expect(startTurn.mock.calls[0]?.[0]).not.toHaveProperty("agentId");
});
