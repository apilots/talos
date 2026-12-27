import { useEffect, useMemo, useState } from "react";
import type { MemorySearchHit } from "@talos/sdk-browser";

// Cached pages may outlive a temporary entry. Wake only at the next deadline.
export function useActiveEntries(items: MemorySearchHit[]) {
  const [clock, setClock] = useState(Date.now);
  const visible = useMemo(() => {
    const now = Math.max(clock, Date.now());
    return items.filter(({ source }) => source.expiresAt == null || source.expiresAt * 1000 > now);
  }, [items, clock]);
  const next = visible.reduce((min, { source }) => Math.min(min, source.expiresAt ?? Infinity), Infinity);
  useEffect(() => {
    if (!Number.isFinite(next)) return;
    const timer = window.setTimeout(() => setClock(Date.now()), Math.min(2_147_483_647, next * 1000 - Date.now()));
    return () => window.clearTimeout(timer);
  }, [next, clock]);
  return visible;
}
