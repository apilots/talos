/** Runs in the website's isolated world. Never read field contents or change the selection. */
export function inputCaret(): { x: number; y: number } | undefined {
  // Forms can move focus in an input handler (for example, to the next digit).
  const world = globalThis as typeof globalThis & { fillField?: WeakRef<Element> };
  const field = world.fillField?.deref();
  delete world.fillField;
  if (!(field instanceof HTMLElement) || field !== document.activeElement) return;
  const bounds = field.getBoundingClientRect();
  if (!bounds.width || !bounds.height) return;

  let caret: DOMRect | undefined;
  if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) {
    // Fill replaces the selection. Probe the trailing edge of the last visible line,
    // then accept Chromium's actual caret rectangle only at the insertion offset.
    if (field.getAttribute("type")?.toLowerCase() !== "password") {
      const rtl = getComputedStyle(field).direction === "rtl";
      const point = document.caretPositionFromPoint(
        rtl ? bounds.left + 2 : bounds.right - 2,
        field instanceof HTMLTextAreaElement ? bounds.bottom - 2 : bounds.top + bounds.height / 2,
      );
      if (point?.offsetNode === field && point.offset === field.selectionEnd) {
        caret = point.getClientRect() ?? undefined;
      }
    }
  } else if (field.isContentEditable) {
    const selection = document.getSelection();
    if (selection?.isCollapsed && selection.rangeCount && field.contains(selection.anchorNode)) {
      caret = selection.getRangeAt(0).getBoundingClientRect();
    }
  } else return;

  if (caret?.height && caret.x >= bounds.left && caret.x <= bounds.right) {
    return { x: caret.x, y: caret.top + caret.height / 2 };
  }
  // Passwords, custom controls and an ambiguous text offset get a field-edge marker.
  return { x: bounds.right - 7, y: bounds.top + Math.min(20, bounds.height / 2) };
}
