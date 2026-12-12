import { useEffect, useState } from "react";

/** Refresh displayed wall time only while a visible timer needs it. */
export function useNowMs(enabled: boolean, intervalMs = 1000) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    if (!enabled) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [enabled, intervalMs]);
  return enabled ? Date.now() : nowMs;
}
