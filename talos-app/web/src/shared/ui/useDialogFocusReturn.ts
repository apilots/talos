import { useState, type RefObject } from "react";

/** A deferred close must respect focus that moved to another control. */
export function canRestoreFocus() {
  return document.activeElement === document.body;
}

export function useDialogFocusReturn(fallback?: RefObject<HTMLElement | null>) {
  const [trigger] = useState(() => document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null);
  return (event: Event) => {
    event.preventDefault();
    if (!canRestoreFocus()) return;
    const target = trigger?.isConnected ? trigger : fallback?.current;
    if (target?.isConnected) target.focus();
  };
}
