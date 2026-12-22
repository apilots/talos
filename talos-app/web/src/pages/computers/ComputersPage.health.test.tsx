// @vitest-environment jsdom
import { fireEvent, screen, within } from "@testing-library/react";
import { expect, it } from "vitest";
import { mocks, show } from "./ComputersPage.test-support";
import { useAppStore } from "@/shared/store/app-store";

it("shows Talos Connections' online status and reported service details", async () => {
  useAppStore.getState().setConnection({ controlPlaneEndpoint: "https://control.example" });
  mocks.fetch.mockResolvedValueOnce(Response.json({
    status: "healthy",
    service: "talos-gateway-http",
    timestamp: "2026-12-01T10:20:30Z",
    auth_enabled: true,
    cloud_auth_url: "https://login.example",
  }));
  await show();
  const control = screen.getByRole("button", { name: "Inspect Talos Connections" });
  fireEvent.click(control);
  const details = within(screen.getByRole("complementary", { name: "Manage computers" }));
  expect(await details.findByText("Online")).toBeVisible();
  expect(within(control).getByText("Online")).toBeVisible();
  expect(details.getByText("talos-gateway-http")).toBeVisible();
  expect(details.getByText("Enabled")).toBeVisible();
  expect(details.getByText("https://login.example")).toBeVisible();
  expect(details.getByText("Server time")).toBeVisible();
  expect(mocks.fetch).toHaveBeenCalledWith("https://control.example/health", expect.anything());
});

it("shows an unreachable Talos Connections hub as offline", async () => {
  await show();
  const control = screen.getByRole("button", { name: "Inspect Talos Connections" });
  fireEvent.click(control);
  const details = within(screen.getByRole("complementary", { name: "Manage computers" }));
  expect(await details.findByText("Offline")).toBeVisible();
  expect(within(control).getByText("Offline")).toBeVisible();
});

it("shows an unconfigured Desktop Talos Connections hub without sending a probe", async () => {
  mocks.desktop.mockReturnValue({});
  await show();
  fireEvent.click(screen.getByRole("button", { name: "Inspect Talos Connections" }));
  const details = within(screen.getByRole("complementary", { name: "Manage computers" }));
  expect(details.getByText("Not configured")).toBeVisible();
  expect(mocks.fetch).not.toHaveBeenCalled();
});

it("checks the Desktop Talos Connections hub through its native transport", async () => {
  mocks.desktop.mockReturnValue({});
  useAppStore.getState().setConnection({ controlPlaneEndpoint: "https://control.example" });
  mocks.fetch.mockReturnValue(new Promise(() => {}));
  await show();
  fireEvent.click(screen.getByRole("button", { name: "Inspect Talos Connections" }));
  const details = within(screen.getByRole("complementary", { name: "Manage computers" }));
  expect(details.getByText("Checking…")).toBeVisible();
  expect(mocks.fetch).toHaveBeenCalledWith("talos-cloud://server/health", expect.anything());
});
