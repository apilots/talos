// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { ContributorsEmbedView } from "./ContributorsEmbedView";

const external = vi.hoisted(() => vi.fn<() => Promise<void>>());
vi.mock("@/shared/lib/open-external", () => ({ openExternalUrl: external }));

let mockDesktopBridge: unknown = undefined;

vi.mock("@/shared/api/desktop-client", () => ({
  getDesktopBridge: () => mockDesktopBridge,
}));

describe("ContributorsEmbedView", () => {
  afterEach(() => {
    cleanup();
    external.mockReset();
    mockDesktopBridge = undefined;
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  });

  it("renders the official contributors wall by default with theme sync and trusted embed permissions", () => {
    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);

    const wallTab = screen.getByRole("tab", { name: "Contributors Wall" });
    const cardTab = screen.getByRole("tab", { name: "Contributor Card" });
    expect(wallTab.getAttribute("aria-selected")).toBe("true");
    expect(cardTab.getAttribute("aria-selected")).toBe("false");

    const frame = screen.getByTitle("Talos Contributors Wall");
    expect(frame.getAttribute("src")).toBe("https://talos.love/contributors?theme=dark");
    expect(frame.getAttribute("sandbox")).toContain("allow-popups");
    expect(frame.getAttribute("sandbox")).toContain("allow-downloads");
    expect(frame.getAttribute("allow")).toBe("clipboard-write");

    const externalLink = screen.getByRole("link", { name: "Open in browser" });
    expect(externalLink.getAttribute("href")).toBe("https://talos.love/contributors");
    expect(externalLink.getAttribute("target")).toBe("_blank");
    expect(externalLink.getAttribute("rel")).toBe("noopener noreferrer");
  });

  it("uses localized /zh routes when locale is zh-CN", () => {
    render(<ContributorsEmbedView locale="zh-CN" uiTheme="light" />);

    const frame = screen.getByTitle("Talos Contributors Wall");
    expect(frame.getAttribute("src")).toBe("https://talos.love/zh/contributors?theme=light");
    expect(screen.getByRole("link", { name: "Open in browser" }).getAttribute("href")).toBe(
      "https://talos.love/zh/contributors",
    );
  });

  it("respects valid VITE_TALOS_OFFICIAL_URL overrides and rejects unsafe protocols", () => {
    vi.stubEnv("VITE_TALOS_OFFICIAL_URL", "http://127.0.0.1:4173/");
    const { unmount } = render(<ContributorsEmbedView locale="en" uiTheme="dark" />);
    expect(screen.getByTitle("Talos Contributors Wall").getAttribute("src")).toBe(
      "http://127.0.0.1:4173/contributors?theme=dark",
    );
    unmount();

    vi.stubEnv("VITE_TALOS_OFFICIAL_URL", "javascript:alert(1)");
    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);
    expect(screen.getByTitle("Talos Contributors Wall").getAttribute("src")).toBe(
      "https://talos.love/contributors?theme=dark",
    );
  });

  it("supports ArrowLeft/ArrowRight/Home/End tab navigation and custom handle lookup", () => {
    render(<ContributorsEmbedView locale="en" uiTheme="light" />);

    const wallTab = screen.getByRole("tab", { name: "Contributors Wall" });
    const cardTab = screen.getByRole("tab", { name: "Contributor Card" });

    fireEvent.keyDown(wallTab, { key: "ArrowRight" });
    expect(cardTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(cardTab);

    fireEvent.keyDown(cardTab, { key: "ArrowLeft" });
    expect(wallTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(wallTab);

    fireEvent.keyDown(wallTab, { key: "End" });
    expect(cardTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(cardTab);

    let frame = screen.getByTitle("Talos Contributor Card (xuvyn)");
    expect(frame.getAttribute("src")).toBe("https://talos.love/c/xuvyn?theme=light");

    const input = screen.getByLabelText("Contributor handle");
    fireEvent.change(input, { target: { value: "@realxiliu" } });
    fireEvent.submit(input.closest("form")!);

    frame = screen.getByTitle("Talos Contributor Card (realxiliu)");
    expect(frame.getAttribute("src")).toBe("https://talos.love/c/realxiliu?theme=light");
    expect(screen.getByRole("link", { name: "Open in browser" }).getAttribute("href")).toBe(
      "https://talos.love/c/realxiliu",
    );

    fireEvent.keyDown(cardTab, { key: "Home" });
    expect(wallTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(wallTab);
  });

  it("validates invalid handles without changing the active iframe URL", () => {
    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);
    fireEvent.click(screen.getByRole("tab", { name: "Contributor Card" }));

    const input = screen.getByLabelText("Contributor handle");
    fireEvent.change(input, { target: { value: "../bad/handle" } });
    fireEvent.submit(input.closest("form")!);

    expect(screen.getByRole("alert").textContent).toBe(
      "Enter a valid GitHub handle (letters, numbers, or hyphens).",
    );
    const frame = screen.getByTitle("Talos Contributor Card (xuvyn)");
    expect(frame.getAttribute("src")).toBe("https://talos.love/c/xuvyn?theme=dark");
  });

  it("re-mounts the sandboxed frame when Refresh is clicked", () => {
    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);

    const firstFrame = screen.getByTitle("Talos Contributors Wall");
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    const secondFrame = screen.getByTitle("Talos Contributors Wall");

    expect(secondFrame).not.toBe(firstFrame);
  });

  it("surfaces native desktop browser load errors", async () => {
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        disconnect() {}
      },
    );
    mockDesktopBridge = {
      preview: {
        browser: vi.fn().mockRejectedValue(new Error("offline")),
        onBrowserState: () => () => undefined,
      },
    };
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => undefined);

    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);

    expect((await screen.findByRole("alert")).textContent).toBe(
      "Could not load the contributors page inside the embedded browser.",
    );
    errorSpy.mockRestore();
  });
  it("uses the existing external-browser capability and reports opening failures", async () => {
    external.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("Unavailable"));
    render(<ContributorsEmbedView locale="en" uiTheme="dark" />);
    fireEvent.click(screen.getByRole("link", { name: "Open in browser" }));
    await waitFor(() => expect(external).toHaveBeenCalledWith("https://talos.love/contributors"));
    fireEvent.click(screen.getByRole("link", { name: "Open in browser" }));
    expect((await screen.findByRole("alert")).textContent).toBe("Could not open the contributors page in your browser.");
  });

});
