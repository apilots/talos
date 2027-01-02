// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { onlineManager } from "@tanstack/react-query";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { resetTalosClientFactory, setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { renderWithQueryClient } from "@/shared/test/query-wrapper";
import { installRadixTestEnvironment, selectOption } from "./models/settingsTestUtils";
import { SettingsAgentProvidersSection } from "./SettingsAgentProvidersSection";

installRadixTestEnvironment();
vi.mock("@/features/computers", () => ({
  useComputers: () => ({ selectedId: "computer-b", scope: "test", selected: { available: true, displayName: "Computer B" } }),
  useProductScope: () => "test",
  useSelectedComputerId: () => "computer-b",
}));

const config = { get: vi.fn(), update: vi.fn() };
const list = vi.fn();
const accountStatus = vi.fn();
const target = { nodeId: "computer-b" };
const model = { provider: "openai", id: "a" };

beforeEach(() => {
  accountStatus.mockResolvedValue({ accounts: [], refreshedAt: 100 });
  const agentProviders = { accountStatus, list: vi.fn().mockResolvedValue({ data: [
    { providerKind: "kernel", available: true }, { providerKind: "codex", available: true },
    { providerKind: "claude", available: false, unavailableReason: "missingCli" },
    { providerKind: "pi", available: false, unavailableReason: "missingNpm" },
  ] }) };
  setTalosClientFactory(() => ({ config, agentProviders, models: { list } }) as unknown as TalosWebClient);
  config.get.mockResolvedValue({ type: "agentProviders", config: {} });
  config.update.mockResolvedValue({ type: "agentProviders", config: {} });
  list.mockResolvedValue({
    models: ["Alpha", "Beta"].map(name => ({
      provider: model.provider, id: name[0].toLowerCase(), name,
      selection_capabilities: { reasoning: "effort", default_reasoning_effort: "medium", reasoning_efforts: ["medium", "high"] },
    })),
    defaultModelSelection: { modelRef: model, reasoningEffort: "medium" },
    permissionModes: ["askForApproval", "fullAccess"], defaultPermissionMode: "askForApproval",
  });
});

afterEach(() => { cleanup(); resetTalosClientFactory(); vi.restoreAllMocks(); vi.clearAllMocks(); });

const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));

it("confirms a permission-only override on the selected Computer without pinning its dynamic model", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await screen.findByRole("button", { name: /Alpha/ });
  expect(config.get).toHaveBeenCalledWith("agentProviders", target);
  await selectOption(screen.getByRole("combobox", { name: "Agent Provider" }), "Codex");
  await screen.findByRole("button", { name: /Alpha/ });
  expect(list).toHaveBeenCalledWith({ ...target, providerKind: "codex" });
  click("Default · Ask for approval");
  click(/^Full access/);
  expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  click("Default · Ask for approval");
  click(/^Full access/);
  click("Save");
  await waitFor(() => expect(config.update).toHaveBeenCalledWith({
    type: "agentProviders", value: { providerKind: "codex", defaults: { permissionMode: "fullAccess" } },
  }, target));
  expect(confirm).toHaveBeenCalledTimes(2);
  await waitFor(() => expect(list).toHaveBeenCalledTimes(3));
});

it("refreshes only the selected provider and keeps model and account requests independent", async () => {
  accountStatus.mockRejectedValueOnce(new Error("Quota unavailable"));
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await selectOption(await screen.findByRole("combobox", { name: "Agent Provider" }), "Codex");
  await screen.findByRole("button", { name: "Refresh account and quota" });
  expect(await screen.findByRole("alert")).toBeInTheDocument();
  expect(await screen.findByRole("button", { name: /Alpha/ })).toBeEnabled();
  expect(accountStatus).toHaveBeenCalledWith({ ...target, providerKind: "codex" });
  click("Refresh models");
  await waitFor(() => expect(list).toHaveBeenCalledWith({ ...target, providerKind: "codex", refresh: true }));
  expect(accountStatus).toHaveBeenCalledTimes(1);
  const calls = list.mock.calls.length;
  click("Refresh account and quota");
  await waitFor(() => expect(accountStatus).toHaveBeenCalledWith({ ...target, providerKind: "codex", refresh: true }));
  expect(list).toHaveBeenCalledTimes(calls);
  await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
});

it("keeps subscription quotas across model refresh and updates them on account refresh", async () => {
  const subscription = (usedPercent: number): import("@talos/sdk-core").AppProtocol.AgentProviderAccountStatusResponse => ({
    refreshedAt: BigInt(Math.floor(Date.now() / 1000)),
    accounts: [{ label: null, status: {
      authentication: "authenticated", billingMode: "subscription",
      quota: [{ state: "available", meters: [{
        window: "PT5H", usedPercent, resetsAt: new Date(Date.now() + 7_200_000).toISOString(),
        used: null, remaining: null, limit: null, unit: null,
      }] }],
    } }],
  });
  accountStatus.mockResolvedValueOnce(subscription(28)).mockResolvedValueOnce(subscription(32));
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await selectOption(await screen.findByRole("combobox", { name: "Agent Provider" }), "Codex");
  expect(await screen.findByText("Subscription")).toBeVisible();
  expect(screen.getByText("72% left")).toBeVisible();
  expect(screen.getByText(/Resets in/)).toBeVisible();
  click("Refresh models");
  await waitFor(() => expect(list).toHaveBeenCalledWith({ ...target, providerKind: "codex", refresh: true }));
  await screen.findByRole("button", { name: "Refresh models" });
  expect(accountStatus).toHaveBeenCalledTimes(1);
  expect(screen.getByText("Subscription")).toBeVisible();
  expect(screen.getByText("72% left")).toBeVisible();
  const calls = list.mock.calls.length;
  click("Refresh account and quota");
  expect(await screen.findByText("68% left")).toBeVisible();
  expect(screen.getByText("Subscription")).toBeVisible();
  expect(accountStatus).toHaveBeenLastCalledWith({ ...target, providerKind: "codex", refresh: true });
  expect(list).toHaveBeenCalledTimes(calls);
});

it("saves the only mapped permission when the native default is unmapped and no model is selectable", async () => {
  list.mockResolvedValue({
    models: [], permissionModes: ["askForApproval"],
    defaultModelSelection: { modelRef: { provider: "codex", id: "" }, reasoningEffort: null, agentOptions: {} },
  });
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await selectOption(await screen.findByRole("combobox", { name: "Agent Provider" }), "Codex");
  fireEvent.click(await screen.findByRole("button", { name: "Provider default" }));
  click(/^Ask for approval/);
  click("Save");
  await waitFor(() => expect(config.update).toHaveBeenCalledWith({
    type: "agentProviders", value: { providerKind: "codex", defaults: { permissionMode: "askForApproval" } },
  }, target));
});

it("binds an explicit effort to the displayed model without overriding permissions", async () => {
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  fireEvent.click(await screen.findByRole("button", { name: /Alpha/ }));
  fireEvent.keyDown(screen.getByRole("slider", { name: "Reasoning depth" }), { key: "End" });
  fireEvent.keyDown(document, { key: "Escape" });
  click("Save");
  await waitFor(() => expect(config.update).toHaveBeenCalledWith({
    type: "agentProviders", value: { providerKind: "kernel", defaults: { model, reasoningEffort: "high" } },
  }, target));
});

it("can reset stale defaults after catalog failure and warns before restoring unknown permissions", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
  config.get.mockResolvedValue({ type: "agentProviders", config: { kernel: { model, permissionMode: "askForApproval" } } });
  list.mockRejectedValueOnce(new Error("Model unavailable"));
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await screen.findByRole("alert");
  fireEvent.click(await screen.findByRole("button", { name: "Use provider default" }));
  click("Save");
  expect(confirm).toHaveBeenCalledWith(expect.stringContaining("may enable full access"));
  expect(config.update).not.toHaveBeenCalled();
  click("Save");
  await waitFor(() => expect(config.update).toHaveBeenCalledWith({
    type: "agentProviders", value: { providerKind: "kernel", defaults: null },
  }, target));
});

it("shows only the selected unavailable provider's warning below the picker", async () => {
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await screen.findByRole("button", { name: /Alpha/ });
  const picker = screen.getByRole("combobox", { name: "Agent Provider" });
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
  await selectOption(picker, "Claude Code");
  const warning = await screen.findByRole("status");
  expect(warning).toHaveClass("text-warning");
  expect(warning).toHaveTextContent(/find claude/);
  expect(picker).not.toHaveTextContent(/find claude/);
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  await selectOption(picker, "Pi");
  expect(await screen.findByRole("status")).toHaveTextContent(/Install npm/);
  expect(screen.getByRole("status")).not.toHaveClass("text-warning");
  expect(list).toHaveBeenCalledTimes(1);
  await selectOption(picker, "Talos");
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});

it("keeps reset available when the selected provider is missing", async () => {
  config.get.mockResolvedValue({ type: "agentProviders", config: { claude: { model } } });
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await screen.findByRole("button", { name: /Alpha/ });
  await selectOption(screen.getByRole("combobox", { name: "Agent Provider" }), "Claude Code");
  click("Use provider default");
  click("Save");
  await waitFor(() => expect(config.update).toHaveBeenCalledWith({
    type: "agentProviders", value: { providerKind: "claude", defaults: null },
  }, target));
});

it("shows the actual model request error for an installed ACP provider", async () => {
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await screen.findByRole("button", { name: /Alpha/ });
  list.mockRejectedValue(new Error("Authentication required. Sign in to Codex."));
  await selectOption(screen.getByRole("combobox", { name: "Agent Provider" }), "Codex");
  expect(await screen.findByRole("alert")).toHaveTextContent("Authentication required. Sign in to Codex.");
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});

it("reports a config request failure separately from a missing CLI", async () => {
  config.get.mockRejectedValue(new Error("Settings request failed"));
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  await selectOption(screen.getByRole("combobox", { name: "Agent Provider" }), "Claude Code");
  expect(await screen.findByRole("status")).toHaveTextContent("claude");
  expect(await screen.findByRole("alert")).toHaveTextContent("Settings request failed");
});

it("does not mistake a failed provider list request for an unavailable CLI", async () => {
  const agentProviders = { list: vi.fn().mockRejectedValue(new Error("Provider request failed")) };
  setTalosClientFactory(() => ({ config, agentProviders, models: { list } }) as unknown as TalosWebClient);
  renderWithQueryClient(<SettingsAgentProvidersSection />);
  expect(await screen.findByRole("alert")).toHaveTextContent("Provider request failed");
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});

it("does not diagnose missing tools before the provider list has loaded", () => {
  const online = onlineManager.isOnline();
  onlineManager.setOnline(false);
  try {
    renderWithQueryClient(<SettingsAgentProvidersSection />);
    expect(screen.queryByText(/ACP adapter/)).not.toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  } finally {
    onlineManager.setOnline(online);
  }
});
