// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { setDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import { DesktopBrowserPage } from "./DesktopBrowserPage";
import {
  desktopBrowserRequest,
  fillDesktopBrowserPassword,
  lookupDesktopBrowserPasswords,
  queryDesktopBrowserHistory,
} from "./desktop-browser";
vi.mock("./desktop-browser", () => ({
  desktopBrowserRequest: vi.fn(() => Promise.resolve(null)),
  queryDesktopBrowserHistory: vi.fn(() => Promise.resolve([])),
  lookupDesktopBrowserPasswords: vi.fn(() => Promise.resolve([])),
  fillDesktopBrowserPassword: vi.fn(() => Promise.resolve(true)),
}));
const tab = { id: "1", title: "Page", url: "https://example.test/", back: true, forward: false, loading: false };
beforeEach(() => {
  vi.clearAllMocks();useAppStore.setState({ desktopBrowser: { sessionId: "bound", revision: 1, error: null, tabs: [], revealTabId: null } });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ x: 500, y: 100, width: 480, height: 600 } as DOMRect);
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([{}] as unknown as DOMRectList);
});
afterEach(() => { cleanup();vi.unstubAllGlobals();vi.restoreAllMocks(); });
it.each([
  [" localhost:3000/preview?next=https://other.test/#section ", "http://localhost:3000/preview?next=https://other.test/#section"],
  ["http://example.test/page", "http://example.test/page"],
  ["https://example.test/page", "https://example.test/page"],
])("submits %s through Enter and the address button as %s", async (input, expected) => {
  const user = userEvent.setup();
  render(<DesktopBrowserPage tab={tab} selected />);
  const address = screen.getByRole("textbox", { name: "Web address" });
  fireEvent.change(address, { target: { value: input } });
  const request = { kind: "navigate", sessionId: "bound", tabId: "1", url: expected };
  await user.type(address, "{Enter}");
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith(request);
  vi.mocked(desktopBrowserRequest).mockClear();
  await user.click(screen.getByRole("button", { name: "Go to address" }));
  expect(desktopBrowserRequest).toHaveBeenCalledExactlyOnceWith(request);
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

it("withdraws native presentation for collapse, overlays and minimization while retaining the target", async() => {
  const { rerender } = render(<dialog open><DesktopBrowserPage tab={tab} selected /></dialog>);
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith({ kind: "present", sessionId: "bound", tabId: "1", bounds: { x: 500, y: 100, width: 480, height: 600 } });
  const overlay = document.createElement("div");overlay.setAttribute("role", "dialog");document.body.append(overlay);
  await waitFor(() => expect(desktopBrowserRequest).toHaveBeenLastCalledWith({ kind: "present", sessionId: "bound", tabId: null, bounds: null }));
  overlay.remove();await waitFor(() => expect(desktopBrowserRequest).toHaveBeenLastCalledWith(expect.objectContaining({ tabId: "1" })));
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");fireEvent(document, new Event("visibilitychange"));
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith(expect.objectContaining({ tabId: null, bounds: null }));
  visibility.mockReturnValue("visible");fireEvent(document, new Event("visibilitychange"));
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith(expect.objectContaining({ tabId: "1" }));
  vi.mocked(desktopBrowserRequest).mockClear();
  rerender(<dialog open><DesktopBrowserPage tab={tab} selected={false} /></dialog>);
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith({ kind: "present", sessionId: "bound", tabId: null, bounds: null });
});
it("preserves an edited address during host navigation and submits real native navigation controls", async() => {
  const { rerender } = render(<DesktopBrowserPage tab={tab} selected />);
  const address = screen.getByRole("textbox", { name: "Web address" });
  fireEvent.focus(address);fireEvent.change(address, { target: { value: "example.test/draft" } });
  rerender(<DesktopBrowserPage tab={{ ...tab, url: "https://example.test/elsewhere" }} selected />);
  expect(address).toHaveValue("example.test/draft");
  fireEvent.submit(address.closest("form")!);
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith({ kind: "navigate", sessionId: "bound", tabId: "1", url: "http://example.test/draft" });
  fireEvent.click(screen.getByRole("button", { name: "Back" }));
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith({ kind: "back", sessionId: "bound", tabId: "1" });
  expect(screen.getByRole("button", { name: "Forward" })).toBeDisabled();
  await act(async() => {});
});

it("submits the full original URL when clicking Go while show_full_url is false", async () => {
  const user = userEvent.setup();
  setDesktopBrowserPreferences({
    link_open_destination: "in_app",
    local_url_open_destination: "in_app",
    show_full_url: false,
  });
  const full = "https://example.com/docs?tab=1#top";
  render(<DesktopBrowserPage tab={{ ...tab, url: full }} selected />);
  const address = screen.getByRole("textbox", { name: "Web address" });
  expect(address).toHaveValue("example.com/docs");

  // Focus expands to full URL; clicking Go blurs before submit and must preserve full URL
  await user.click(address);
  expect(address).toHaveValue(full);
  await user.click(screen.getByRole("button", { name: "Go to address" }));
  expect(desktopBrowserRequest).toHaveBeenLastCalledWith({
    kind: "navigate",
    sessionId: "bound",
    tabId: "1",
    url: full,
  });
});

it("populates imported browser history suggestions when typing in the address bar", async () => {
  vi.mocked(queryDesktopBrowserHistory).mockResolvedValue([
    { url: "https://talos.example/docs", title: "Talos Docs", visitCount: 5, lastVisitTime: 1750000000000 },
  ]);
  const user = userEvent.setup();
  render(<DesktopBrowserPage tab={tab} selected />);
  const address = screen.getByRole("textbox", { name: "Web address" });

  await user.click(address);
  await user.clear(address);
  await user.type(address, "talos");

  await waitFor(() => {
    expect(queryDesktopBrowserHistory).toHaveBeenLastCalledWith("talos", 8);
  });
  const listId = address.getAttribute("list");
  expect(listId).toBeTruthy();
  const datalist = document.getElementById(listId!);
  expect(datalist?.querySelector('option[value="https://talos.example/docs"]')).not.toBeNull();
});

it("shows the saved-password fill button for matching origins and triggers main-process fill on click", async () => {
  vi.mocked(lookupDesktopBrowserPasswords).mockResolvedValue([
    { id: "cred-0123456789abcdef01234567", originUrl: "https://example.test", username: "alice@example.test" },
  ]);
  const user = userEvent.setup();
  render(<DesktopBrowserPage tab={tab} selected />);

  const keyBtn = await screen.findByRole("button", { name: "Fill saved password" });
  await user.click(keyBtn);
  const item = await screen.findByRole("menuitem", { name: "alice@example.test" });
  await user.click(item);
  expect(fillDesktopBrowserPassword).toHaveBeenCalledWith("1", "cred-0123456789abcdef01234567");
});
