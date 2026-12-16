import { ArrowUpToLine } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import type { DesktopUpdate } from "../../../../shared/desktop-updates";

export function DesktopUpdateButton() {
  const { t, i18n } = useTranslation("computers");
  const updates = getDesktopBridge()?.updates;
  const [update, setUpdate] = useState<DesktopUpdate>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!updates) return;
    let active = true;
    const receive = (next: DesktopUpdate) => {
      if (active) setUpdate(next);
    };
    let revision = 0;
    const unsubscribe = updates.onChange(next => {
      revision++;
      receive(next);
    });
    const check = () => {
      const requested = ++revision;
      void updates.check().catch(() => null).then(next => {
        if (requested === revision) receive(next);
      });
    };
    check();
    const timer = window.setInterval(check, 6 * 60 * 60 * 1000);
    return () => {
      active = false;
      window.clearInterval(timer);
      unsubscribe();
    };
  }, [updates]);

  if (!updates || !update) return null;
  const { version, progress } = update;
  const label = progress === null ? t("desktop.update", { version }) : t("desktop.downloading", { version, progress });
  return <div className="relative flex size-10 items-center justify-center">
    <button type="button" title={label} aria-label={label} aria-disabled={progress !== null}
      className="flex size-8 items-center justify-center rounded-full bg-blue-600 text-white shadow-sm ring-4 ring-blue-500/15 transition hover:bg-blue-700 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-blue-500 aria-disabled:cursor-progress"
      onClick={() => {
        if (progress !== null) return;
        setFailed(false);
        void updates.install(i18n.language).catch(() => setFailed(true));
      }}>
      {progress === null ? <ArrowUpToLine aria-hidden="true" size={18} strokeWidth={2.5} />
        : <span className="text-[10px] font-semibold tabular-nums">{progress}%</span>}
    </button>
    {failed && <span role="alert" className="absolute left-full ml-2 w-max rounded-lg border border-border bg-card px-3 py-2 text-xs text-ink shadow-panel">{t("desktop.updateFailed")}</span>}
  </div>;
}
