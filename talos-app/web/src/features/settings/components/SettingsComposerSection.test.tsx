// @vitest-environment jsdom
import "@/shared/i18n/setup";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { QueryClient } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetTalosClientFactory, setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { SettingsComposerSection } from "./SettingsComposerSection";

vi.mock("@/features/computers", () => ({
  useProductScope: () => "test",
  useSelectedComputerId: () => "worker",
}));

afterEach(() => {
  cleanup();
  resetTalosClientFactory();
});

const denied = new TalosApiError({ code: AppProtocol.ErrorCode.PermissionDenied, message: "Denied", localization: null });

function renderComposer(get: ReturnType<typeof vi.fn>, update = vi.fn()) {
  setTalosClientFactory(() => ({ config: { get, update } }) as unknown as TalosWebClient);
  const client = new QueryClient({ defaultOptions: { queries: { retry: 1, retryDelay: 0 } } });
  render(<SettingsComposerSection canManageConfig />, { wrapper: createQueryWrapper(client) });
}

it("hides the product policy without retrying when a Computer owner cannot read it", async () => {
  const get = vi.fn().mockRejectedValue(denied);
  renderComposer(get);
  await waitFor(() => expect(screen.queryByRole("group")).toBeNull());
  expect(get).toHaveBeenCalledWith("sessionMessageSendPolicy", { nodeId: "worker" });
  expect(get).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("alert")).toBeNull();
});

it("retries and reports other policy read failures", async () => {
  const get = vi.fn().mockRejectedValue(new Error("Offline"));
  renderComposer(get);
  expect((await screen.findByRole("alert")).textContent).toBeTruthy();
  expect(get).toHaveBeenCalledTimes(2);
});

it("shows a readable policy and reports denied updates", async () => {
  const get = vi.fn().mockResolvedValue({ type: "sessionMessageSendPolicy", policy: "queue" });
  const update = vi.fn().mockRejectedValue(denied);
  renderComposer(get, update);
  await screen.findByRole("button", { pressed: true });
  fireEvent.click(screen.getByRole("button", { pressed: false }));
  expect((await screen.findByRole("alert")).textContent).toBeTruthy();
  expect(update).toHaveBeenCalledWith({ type: "sessionMessageSendPolicy", value: "steer" }, { nodeId: "worker" });
});
