/** Self-contained DOM components for the isolated world. No preload or page bridge. */
export function renderMarker(css: string, point: { x: number; y: number } | undefined, click: boolean) {
  const world = globalThis as typeof globalThis & { dismissMarker?: () => void; markerSheet?: CSSStyleSheet };
  world.dismissMarker?.();
  if (!point) return;
  const { x, y } = point;
  if (x < 0 || x >= innerWidth || y < 0 || y >= innerHeight) return;

  const host = document.createElement("span");
  host.inert = true;
  host.setAttribute("aria-hidden", "true");
  const root = host.attachShadow({ mode: "closed" });
  if (!world.markerSheet) {
    world.markerSheet = new CSSStyleSheet();
    world.markerSheet.replaceSync(css);
  }
  root.adoptedStyleSheets = [world.markerSheet];

  function place(node: HTMLElement | SVGElement, name: string) {
    node.classList.add(name);
    node.style.left = x + "px";
    node.style.top = y + "px";
    root.append(node);
  }

  if (click) {
    place(document.createElement("span"), "ripple");
    const ns = "http://www.w3.org/2000/svg";
    const arrow = document.createElementNS(ns, "svg");
    arrow.setAttribute("viewBox", "0 0 21 25");
    const { width, height } = arrow.viewBox.baseVal;
    arrow.style.scale = [x + width > innerWidth ? -1 : 1, y + height > innerHeight ? -1 : 1].join(" ");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", "M2 2L19 14L12 14.5L15.8 21L12.3 23L8.5 16L4 21Z");
    path.setAttribute("fill", "currentColor");
    path.setAttribute("stroke", "white");
    path.setAttribute("stroke-linejoin", "round");
    path.setAttribute("stroke-width", "2");
    arrow.append(path);
    place(arrow, "pointer");
  } else place(document.createElement("span"), "caret");

  const badge = document.createElement("span");
  badge.textContent = "Agent";
  badge.className = "badge";
  root.append(badge);

  const listeners = new AbortController();
  const timer = setTimeout(dismiss, click ? 1050 : 1450);
  function dismiss() {
    clearTimeout(timer);
    listeners.abort();
    host.remove();
    delete world.dismissMarker;
  }
  world.dismissMarker = dismiss;
  for (const event of ["scroll", "resize", "pagehide", "pointerdown", "keydown"]) {
    window.addEventListener(event, dismiss, { capture: true, passive: true, signal: listeners.signal });
  }
  document.documentElement.append(host);
}
