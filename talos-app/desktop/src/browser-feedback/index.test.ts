import type { WebContents, WebSource } from "electron";
import { afterEach, expect, it, vi } from "vitest";
import { BrowserFeedback } from "./index";

function website(feedback: BrowserFeedback) {
  const execute = vi.fn<(world: number, scripts: WebSource[]) => Promise<unknown>>().mockResolvedValue(true);
  const target = {
    executeJavaScriptInIsolatedWorld: execute,
    isDestroyed: vi.fn(() => false),
    isLoadingMainFrame: vi.fn(() => false),
  };
  const contents = target as unknown as WebContents;
  return { contents, execute, target, ...feedback.bind(contents) };
}

afterEach(() => { vi.useRealTimers(); });

it("keeps markers scoped to the presented tab and clears only on withdrawal", () => {
  const feedback = new BrowserFeedback();
  const a = website(feedback), b = website(feedback);
  a.click(12.5, 27);
  feedback.present(a.contents);
  b.click(12.5, 27);
  a.click(Infinity, 27);
  expect(a.execute).not.toHaveBeenCalled();
  expect(b.execute).not.toHaveBeenCalled();

  a.click(12.5, 27);
  feedback.present(a.contents);
  expect(a.execute).toHaveBeenCalledTimes(1);
  const script = a.execute.mock.calls[0][1][0].code;
  expect(script).toContain('{"x":12.5,"y":27}');
  expect(script).not.toContain("caretPositionFromPoint");
  feedback.present(b.contents);
  expect(a.execute).toHaveBeenCalledTimes(2);
  a.click(12.5, 27);
  expect(a.execute).toHaveBeenCalledTimes(2);
  b.click(2, 3);
  feedback.present();
  expect(b.execute).toHaveBeenCalledTimes(2);
});

it("prepares a fill only in the visible isolated world and drops it on withdrawal", async () => {
  const feedback = new BrowserFeedback(), tab = website(feedback);
  expect(await tab.prepareFill()).toBeUndefined();
  feedback.present(tab.contents);
  const show = await tab.prepareFill();
  expect(show).toBeDefined();
  const [world] = tab.execute.mock.calls[0];
  expect(world).toBeGreaterThan(999);
  feedback.present();
  show?.();
  expect(tab.execute).toHaveBeenCalledTimes(1);
});

it("waits for marker removal on a just-hidden tab before capture", async () => {
  const feedback = new BrowserFeedback(), tab = website(feedback);
  feedback.present(tab.contents);
  tab.click(30, 40);
  let painted!: () => void;
  tab.execute.mockImplementationOnce(() => new Promise<void>(resolve => { painted = resolve; }));
  feedback.present();
  const captured = vi.fn();
  const pending = feedback.beforeCapture(tab.contents).then(captured);
  await new Promise(resolve => setImmediate(resolve));
  expect(captured).not.toHaveBeenCalled();
  painted();
  await pending;
  expect(captured).toHaveBeenCalledTimes(1);
});

it("leaves navigation, a lost context and a stopped compositor safe for capture", async () => {
  vi.useFakeTimers();
  const feedback = new BrowserFeedback(), tab = website(feedback);
  feedback.present(tab.contents);
  tab.target.isLoadingMainFrame.mockReturnValueOnce(true);
  expect(await tab.prepareFill()).toBeUndefined();
  expect(tab.execute).not.toHaveBeenCalled();
  tab.execute.mockRejectedValueOnce(new Error("Context discarded"));
  tab.click(1, 2);
  tab.execute.mockImplementationOnce(() => new Promise<void>(() => {}));
  const ready = feedback.beforeCapture(tab.contents);
  await vi.advanceTimersByTimeAsync(150);
  await ready;
  await feedback.beforeCapture(tab.contents);
  expect(tab.execute).toHaveBeenCalledTimes(2);
  tab.target.isDestroyed.mockReturnValue(true);
  tab.click(2, 3);
  feedback.present();
  expect(tab.execute).toHaveBeenCalledTimes(2);
});
