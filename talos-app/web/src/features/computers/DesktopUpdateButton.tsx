import { Download } from "lucide-react";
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
    const unsubscribe = updates.onChange(setUpdate);
    const check = () => { void updates.check().catch(() => undefined); };
    check();
    const timer = window.setInterval(check, 6 * 60 * 60 * 1000);
    return () => {
      window.clearInterval(timer);
      unsubscribe();
    };
  }, [updates]);

  if (!updates || !update) return null;
  const { version, progress } = update;
  const label = progress === null ? t("desktop.update", { version }) : t("desktop.downloading", { version, progress });
  return <div className="relative flex size-10 items-center justify-center">
    <button type="button" aria-label={label} aria-disabled={progress !== null}
      className="group flex size-10 items-center justify-center rounded-full hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-ink aria-disabled:cursor-progress"
      onClick={() => {
        if (progress !== null) return;
        setFailed(false);
        void updates.install(i18n.language).catch(() => setFailed(true));
      }}>
      <span className="flex size-6 items-center justify-center rounded-full bg-ink text-background">
        {progress === null ? <Download aria-hidden="true" size={16} />
          : <span className="text-[9px] font-semibold tabular-nums">{progress}%</span>}
      </span>
      {progress === null && <span aria-hidden="true"
        className="pointer-events-none absolute -left-1 bottom-full hidden w-max rounded-full bg-ink px-3 py-1.5 text-xs font-medium text-background shadow-md group-hover:block group-focus-visible:block">
        {t("desktop.updateHint")}
      </span>}
    </button>
    {failed && <span role="alert" className="absolute left-full ml-2 w-max rounded-lg border border-border bg-card px-3 py-2 text-xs text-ink shadow-panel">{t("desktop.updateFailed")}</span>}
  </div>;
}
