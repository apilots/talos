import type { WebContents } from "electron";
import { inputCaret } from "./caret";
import { renderMarker } from "./marker";
import styles from "./marker.css?inline";

export interface InputFeedback {
  click(x: number, y: number): void;
  prepareFill(): Promise<(() => void) | undefined>;
}

// Serialize only self-contained components and numeric coordinates into a dedicated world.
const markerWorld = 1001;
const render = `(${renderMarker.toString()})`;
const css = JSON.stringify(styles);
const caret = `(${inputCaret.toString()})()`;
const rememberField = "globalThis.fillField = new WeakRef(document.activeElement); true";
const clearFrame = `if (globalThis.dismissMarker) {
  globalThis.dismissMarker();
  new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(null))));
}`;

async function run(target: WebContents, code: string): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    if (target.isDestroyed() || target.isLoadingMainFrame()) return false;
    // A navigating, minimized or detached view must never stall the input or capture.
    const result: unknown = await Promise.race([
      target.executeJavaScriptInIsolatedWorld(markerWorld, [{ code }]),
      new Promise<false>(resolve => { timer = setTimeout(() => resolve(false), 120); }),
    ]);
    return result === true;
  } catch {
    // Navigation can destroy the context between the check and the dispatch.
    return false;
  } finally { clearTimeout(timer); }
}

/** One presentation per account. A hidden tab may still have a clean frame pending. */
export class BrowserFeedback {
  private visible?: WebContents;
  private marked = false;
  private readonly clearing = new WeakMap<WebContents, Promise<boolean>>();

  present(target?: WebContents) {
    if (target === this.visible) return;
    if (this.visible) this.clear(this.visible);
    this.visible = target;
  }

  bind(target: WebContents): InputFeedback {
    const show = (click?: { x: number; y: number }) => {
      if (target !== this.visible) return;
      this.marked = true;
      void run(target, `${render}(${css},${click ? JSON.stringify(click) : caret},${!!click})`);
    };
    return {
      click: (x, y) => {
        if (Number.isFinite(x) && Number.isFinite(y)) show({ x, y });
      },
      prepareFill: async () => {
        if (target !== this.visible || !await run(target, rememberField)) return;
        return show;
      },
    };
  }

  private clear(target: WebContents) {
    if (target !== this.visible || !this.marked) return;
    this.marked = false;
    this.clearing.set(target, run(target, clearFrame));
  }

  async beforeCapture(target: WebContents) {
    this.clear(target);
    await this.clearing.get(target);
  }
}
