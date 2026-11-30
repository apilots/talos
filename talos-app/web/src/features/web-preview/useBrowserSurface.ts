import { useEffect, useId, useRef, useState } from "react";
import type { PreviewBrowserState } from "@talos/sdk-app-server/desktop";
import { getDesktopBridge } from "@/shared/api/desktop-client";

/** Native child views do not inherit the renderer's CSS overflow clipping. */
function visibleBounds(target: HTMLElement) {
  const rect = target.getBoundingClientRect();
  let left = Math.max(0, rect.left), top = Math.max(0, rect.top);
  let right = Math.min(window.innerWidth, rect.right), bottom = Math.min(window.innerHeight, rect.bottom);
  for (let ancestor = target.parentElement; ancestor; ancestor = ancestor.parentElement) {
    const style = window.getComputedStyle(ancestor);
    const clipsX = /^(auto|scroll|hidden|clip)$/.test(style.overflowX || style.overflow);
    const clipsY = /^(auto|scroll|hidden|clip)$/.test(style.overflowY || style.overflow);
    if (!clipsX && !clipsY) continue;
    const box = ancestor.getBoundingClientRect();
    const x = box.left + ancestor.clientLeft, y = box.top + ancestor.clientTop;
    if (clipsX) { left = Math.max(left, x); right = Math.min(right, x + ancestor.clientWidth); }
    if (clipsY) { top = Math.max(top, y); bottom = Math.min(bottom, y + ancestor.clientHeight); }
  }
  return { x: left, y: top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) };
}

/** DOM placement only. The native browser owner supplies history and events;
 * Web keeps the existing sandboxed frame and advertises no fabricated history. */
export function useBrowserSurface(url: string | undefined, onNavigate?: (url: string, title: string) => void) {
  const bridge = getDesktopBridge()?.preview;
  const native = bridge?.browser ? bridge : undefined;
  const id = useId();
  const element = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<PreviewBrowserState>();
  const latest = useRef({ url, onNavigate }); latest.current = { url, onNavigate };
  const currentUrl = useRef(url);
  const mounted = useRef(false);
  const available = !!url;
  useEffect(() => {
    if (!native || !available || !element.current) return;
    let disposed = false;
    const publish = (state: PreviewBrowserState | null) => {
      if (!state || disposed || state.id !== id) return;
      currentUrl.current = state.url; setState(state);
      if (/^https?:/.test(state.url)) latest.current.onNavigate?.(state.url, state.title);
    };
    const stop = native.onBrowserState(publish);
    const run = (request: Parameters<typeof native.browser>[0]) => void native.browser(request).then(publish, error => {
      if (!disposed) { console.error("Browser preview failed", error); setState({ id, url: latest.current.url ?? "", title: "", back: false, forward: false, loading: false, error: "loadFailed" }); }
    });
    let previousPlacement = "";
    const layout = () => {
      const target = element.current;
      if (!target) return;
      const bounds = visibleBounds(target);
      const overlay = document.querySelector("[data-radix-popper-content-wrapper], [role='dialog'][data-state='open'], dialog[open]:not(#talos-right-workspace)");
      const visible = !!bounds.width && !!bounds.height && !document.hidden && !overlay && (target.checkVisibility?.() ?? true);
      const placement = JSON.stringify([bounds, visible]);
      if (mounted.current && previousPlacement === placement) return;
      previousPlacement = placement;
      if (!mounted.current) {
        mounted.current = true; currentUrl.current = latest.current.url;
        run({ kind: "mount", id, url: latest.current.url!, bounds, visible });
      } else run({ kind: "layout", id, bounds, visible });
    };
    const resize = new ResizeObserver(layout);
    for (let target: HTMLElement | null = element.current; target; target = target.parentElement) resize.observe(target);
    const overlays = new MutationObserver(layout); overlays.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-state", "open", "hidden", "inert"] });
    document.addEventListener("visibilitychange", layout); window.addEventListener("resize", layout); document.addEventListener("scroll", layout, true);
    layout();
    return () => {
      disposed = true; mounted.current = false; stop(); resize.disconnect(); overlays.disconnect();
      document.removeEventListener("visibilitychange", layout); window.removeEventListener("resize", layout); document.removeEventListener("scroll", layout, true);
      void native.browser({ kind: "close", id }).catch(error => console.warn("Browser preview release failed", error));
    };
  }, [native, id, available]);
  useEffect(() => {
    if (native && mounted.current && url && url !== currentUrl.current) {
      currentUrl.current = url;
      void native.browser({ kind: "navigate", id, url }).catch(error => console.error("Browser preview navigation failed", error));
    }
  }, [native, id, url]);
  return { native: !!native, element, state,
    command: (kind: "back" | "forward" | "reload") => void native?.browser({ kind, id }).catch(error => console.error("Browser preview navigation failed", error)) };
}
export type BrowserSurface = ReturnType<typeof useBrowserSurface>;
