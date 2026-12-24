// @vitest-environment jsdom
import "@/shared/i18n/setup";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { QueryClient } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetTalosClientFactory, setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { useCanManageComputer } from "@/features/computers";
import { sessionMessageSendPolicyOptions } from "@/shared/api/session-message-send-policy";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { SettingsComposerSection } from "./SettingsComposerSection";

function OwnerSettings() {
  const canManage = useCanManageComputer();
  return <SettingsComposerSection canManageConfig={canManage === true} />;
}

afterEach(() => {
  cleanup();
  resetTalosClientFactory();
  useAppStore.setState(useAppStore.getInitialState());
});

const denied = new TalosApiError({ code: AppProtocol.ErrorCode.PermissionDenied, message: "Denied", localization: null });

function renderComposer(get: ReturnType<typeof vi.fn>, update = vi.fn()) {
  const connection = {
    ...useAppStore.getInitialState().connection,
    authStatus: "authenticated" as const,
    authRole: "user" as const,
    userId: "alice",
  };
  const scope = connectionScope(connection);
  useAppStore.setState({ connection, selectedComputers: { [scope]: "computer" } });
  const computer = { nodeId: "computer", ownerUserId: "alice", mode: "remote" };
  const computers = {
    read: vi.fn().mockResolvedValue(computer),
    list: vi.fn().mockResolvedValue({ data: [computer], total: 1, nextCursor: null }),
    local: vi.fn().mockResolvedValue({ nodeId: null }),
  };
  setTalosClientFactory(() => ({ computers, config: { get, update } }) as unknown as TalosWebClient);
  const client = new QueryClient({ defaultOptions: { queries: { retry: 1, retryDelay: 0 } } });
  render(<OwnerSettings />, { wrapper: createQueryWrapper(client) });
  return { client, scope };
}

it("lets a non-admin Computer owner switch follow-up behavior only for the selected Computer", async () => {
  const get = vi.fn().mockResolvedValue({ type: "sessionMessageSendPolicy", policy: "queue" });
  const update = vi.fn().mockResolvedValue({ type: "sessionMessageSendPolicy", policy: "steer" });
  const { client, scope } = renderComposer(get, update);
  const selected = sessionMessageSendPolicyOptions(scope, "computer").queryKey;
  const other = sessionMessageSendPolicyOptions(scope, "other").queryKey;
  client.setQueryData(other, "queue");
  const queue = await screen.findByRole("button", { pressed: true });
  expect(get).toHaveBeenCalledWith("sessionMessageSendPolicy", { nodeId: "computer" });
  const steer = screen.getByRole("button", { pressed: false });
  await waitFor(() => expect(steer.hasAttribute("disabled")).toBe(false));
  fireEvent.click(steer);
  await waitFor(() => expect(steer.getAttribute("aria-pressed")).toBe("true"));
  expect(queue.getAttribute("aria-pressed")).toBe("false");
  expect(update).toHaveBeenCalledWith({ type: "sessionMessageSendPolicy", value: "steer" }, { nodeId: "computer" });
  expect(client.getQueryData(selected)).toBe("steer");
  expect(client.getQueryData(other)).toBe("queue");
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
  const steer = screen.getByRole("button", { pressed: false });
  await waitFor(() => expect(steer.hasAttribute("disabled")).toBe(false));
  fireEvent.click(steer);
  expect((await screen.findByRole("alert")).textContent).toBeTruthy();
  expect(update).toHaveBeenCalledWith({ type: "sessionMessageSendPolicy", value: "steer" }, { nodeId: "computer" });
});

it("does not call config/get when canManageConfig is false, and calls it when true", async () => {
  const get = vi.fn().mockResolvedValue({ type: "sessionMessageSendPolicy", policy: "queue" });
  const connection = {
    ...useAppStore.getInitialState().connection,
    authStatus: "authenticated" as const,
    authRole: "user" as const,
    userId: "bob",
  };
  const scope = connectionScope(connection);
  useAppStore.setState({ connection, selectedComputers: { [scope]: "computer" } });
  setTalosClientFactory(() => ({ config: { get, update: vi.fn() } }) as unknown as TalosWebClient);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });

  const view = render(<SettingsComposerSection canManageConfig={false} />, { wrapper: createQueryWrapper(client) });

  await Promise.resolve();
  expect(get).not.toHaveBeenCalled();
  for (const button of screen.getAllByRole("button")) {
    expect(button).toHaveProperty("disabled", true);
  }
  expect(screen.queryByRole("alert")).toBeNull();

  view.rerender(<SettingsComposerSection canManageConfig />);
  await waitFor(() => expect(get).toHaveBeenCalledWith("sessionMessageSendPolicy", { nodeId: "computer" }));
});
