import { useEffect, useRef } from "react";

import { useTranslation } from "react-i18next";

export function SessionPageEnd({ load, retry }: { load?: () => void; retry?: () => void }) {
  const { t } = useTranslation("common");
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const marker = end.current;
    const root = marker?.closest("[data-session-scroll]");
    if (!load || !marker || !root) return;
    const check = () => {
      const bounds = root.getBoundingClientRect();
      const top = marker.getBoundingClientRect().top;
      if (root.clientHeight && top >= bounds.top && top <= bounds.bottom + 48) load();
    };
    root.addEventListener("scroll", check, { passive: true });
    const fill = () => { if (root.scrollHeight <= root.clientHeight) check(); };
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(fill);
    observer?.observe(root);
    fill();
    return () => {
      observer?.disconnect();
      root.removeEventListener("scroll", check);
    };
  }, [load]);
  if (retry) return <button type="button" className="px-3 py-2 text-sm text-muted" onClick={retry}>{t("retryNow")}</button>;
  return load ? <div ref={end} aria-hidden="true" className="h-px" /> : null;
}
