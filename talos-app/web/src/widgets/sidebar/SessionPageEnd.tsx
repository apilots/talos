import { useEffect, useEffectEvent, useRef } from "react";

import { useTranslation } from "react-i18next";

export function SessionPageEnd({ load, retry, project = false }: { project?: boolean; load?: () => void; retry?: () => void }) {
  const { t } = useTranslation("common");
  const end = useRef<HTMLDivElement>(null);
  const request = useEffectEvent(() => load?.());
  const enabled = Boolean(load);
  useEffect(() => {
    const marker = end.current;
    const root = marker?.closest("[data-session-scroll]");
    if (!enabled || !marker || !root) return;
    const check = () => {
      const bounds = root.getBoundingClientRect();
      const top = marker.getBoundingClientRect().top;
      if (root.clientHeight && top >= (project ? bounds.bottom - 96 : bounds.top) && top <= bounds.bottom + 48) request();
    };
    root.addEventListener("scroll", check, { passive: true });
    const fill = () => { if (!project && root.scrollHeight <= root.clientHeight) check(); };
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(fill);
    observer?.observe(root);
    fill();
    return () => {
      observer?.disconnect();
      root.removeEventListener("scroll", check);
    };
  }, [enabled, project]);
  if (retry) return <button type="button" className="px-3 py-2 text-sm text-muted" onClick={retry}>{t("retryNow")}</button>;
  if (!load) return null;
  return (
    <div ref={end}>
      {project ? (
        <button type="button" className="px-3 py-1 text-sm text-muted" onClick={load}>{t("showMore")}</button>
      ) : <div aria-hidden="true" className="h-px" />}
    </div>
  );
}
