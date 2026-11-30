// @vitest-environment jsdom
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { PreviewBrowserOperation } from "@talos/sdk-app-server/desktop";
import { useBrowserSurface } from "./useBrowserSurface";

const browser = vi.hoisted(() => vi.fn<(operation: PreviewBrowserOperation) => Promise<null>>());
vi.mock("@/shared/api/desktop-client", () => ({ getDesktopBridge: () => ({ preview: { browser, onBrowserState: () => () => undefined } }) }));
let frame = { x: 80, y: 40, width: 500, height: 640 };
const viewport = { x: 80, y: 100, width: 500, height: 400 };
function Surface() {
  const surface = useBrowserSurface("https://example.test/");
  return <div data-testid="viewport" style={{ overflowY: "auto" }}><div ref={surface.element} data-testid="frame" /></div>;
}
beforeEach(() => {
  browser.mockReset().mockResolvedValue(null);
  frame = { x: 80, y: 40, width: 500, height: 640 };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("innerWidth", 1280); vi.stubGlobal("innerHeight", 640);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const value = this.dataset.testid === "frame" ? frame : this.dataset.testid === "viewport" ? viewport : { x: 0, y: 0, width: 1280, height: 640 };
    return new DOMRect(value.x, value.y, value.width, value.height);
  });
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) { return this.getBoundingClientRect().width; });
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) { return this.getBoundingClientRect().height; });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
it("contains native placement within the scroll viewport and hides fully scrolled-out content", async () => {
  const { getByTestId } = render(<Surface />);
  await waitFor(() => expect(browser).toHaveBeenCalledWith(expect.objectContaining({ kind: "mount", visible: true, bounds: viewport })));
  frame = { ...frame, y: -600 };
  act(() => { getByTestId("viewport").dispatchEvent(new Event("scroll")); });
  await waitFor(() => expect(browser).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "layout", visible: false })));
  frame = { x: 80, y: 120, width: 500, height: 300 };
  act(() => { getByTestId("viewport").dispatchEvent(new Event("scroll")); });
  await waitFor(() => expect(browser).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "layout", visible: true, bounds: frame })));
});
it("intersects horizontal clips and the client box inside scroll-container borders", async () => {
  const { getByTestId } = render(<Surface />);
  const container = getByTestId("viewport");
  container.style.overflowX = "hidden";
  Object.defineProperties(container, { clientLeft: { value: 5 }, clientTop: { value: 3 }, clientWidth: { value: 490 }, clientHeight: { value: 394 } });
  frame = { x: -40, y: 40, width: 800, height: 640 };
  act(() => { container.dispatchEvent(new Event("scroll")); });
  await waitFor(() => expect(browser).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "layout", visible: true, bounds: { x: 85, y: 103, width: 490, height: 394 } })));
});
