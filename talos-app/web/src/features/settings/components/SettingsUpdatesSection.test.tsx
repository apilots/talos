// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import { resources } from "@/shared/i18n/resources";
import { SettingsUpdatesSection } from "./SettingsUpdatesSection";

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it("shows the saved channel, checks after switching and supports manual checks", async () => {
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources });
  const settings = vi.fn((channel: string = "stable") => Promise.resolve({ channel, current: "0.1.24" }));
  const check = vi.fn().mockResolvedValueOnce("0.1.25-nightly.20261229").mockResolvedValue(null);
  vi.stubGlobal("talos", { updates: { settings, check } });
  render(<I18nextProvider i18n={i18n}><SettingsUpdatesSection /></I18nextProvider>);
  expect(await screen.findByRole("button", { name: "Stable" })).toHaveAttribute("aria-pressed", "true");
  expect(check).not.toHaveBeenCalled();
  const nightly = screen.getByRole("button", { name: "Nightly" });
  fireEvent.click(nightly);
  expect(await screen.findByRole("status")).toHaveTextContent("0.1.25-nightly.20261229");
  expect(settings).toHaveBeenCalledWith("nightly");
  expect(nightly).toHaveAttribute("aria-pressed", "true");
  fireEvent.click(screen.getByRole("button", { name: "Check for updates" }));
  expect(await screen.findByText("No newer version available.")).toBeInTheDocument();
  expect(check).toHaveBeenCalledTimes(2);
});
