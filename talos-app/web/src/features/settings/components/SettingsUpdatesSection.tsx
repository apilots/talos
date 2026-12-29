import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { UpdateChannel, UpdateSettings } from "../../../../../shared/desktop-updates";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { Panel } from "@/shared/ui/Panel";
import { selectionClasses } from "@/shared/ui/controlStyles";

export function SettingsUpdatesSection() {
  const { t } = useTranslation("settings");
  const updates = getDesktopBridge()?.updates;
  const [settings, setSettings] = useState<UpdateSettings | null>(null);
  const [status, setStatus] = useState<"idle" | "checking" | "failed" | "done" | "saveFailed">("idle");
  const [available, setAvailable] = useState<string | null>(null);

  useEffect(() => {
    if (!updates) return;
    let active = true;
    const load = () => {
      void updates.settings().then(value => {
        if (active) setSettings(value);
      }).catch(() => { if (active) setStatus("saveFailed"); });
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      active = false;
      window.removeEventListener("focus", load);
    };
  }, [updates]);

  async function check(channel?: UpdateChannel) {
    if (!updates) return;
    setStatus("checking");
    if (channel) {
      try {
        setSettings(await updates.settings(channel));
      } catch {
        setStatus("saveFailed");
        return;
      }
    }
    try {
      setAvailable(await updates.check());
      setStatus("done");
    } catch {
      setStatus("failed");
    }
  }

  if (!updates || !settings) return status === "saveFailed" ? <p role="alert">{t("updates.saveFailed")}</p> : null;
  const busy = status === "checking";
  return (
    <section aria-labelledby="settings-updates-heading">
      <h2 id="settings-updates-heading" className="mb-2 text-sm font-medium text-ink">{t("updates.title")}</h2>
      <Panel className="rounded-[var(--radius-panel)] border-border/80 bg-card/[0.82] px-4 py-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-48 flex-1">
            <div id="settings-channel-label" className="text-sm font-medium text-ink">{t("updates.channel")}</div>
            <p className="mt-1 text-sm text-muted">{t(`updates.${settings.channel}`)}</p>
          </div>
          <div role="group" aria-labelledby="settings-channel-label" className="flex gap-1">
            {(["stable", "nightly"] as const).map(channel => (
              <button key={channel} type="button" aria-pressed={settings.channel === channel} disabled={busy}
                className={`rounded-full px-3 py-1.5 text-sm transition disabled:opacity-60 ${settings.channel === channel ? selectionClasses.selected : selectionClasses.idle}`}
                onClick={() => { if (settings.channel !== channel) void check(channel); }}>
                {channel === "stable" ? "Stable" : "Nightly"}
              </button>
            ))}
          </div>
        </div>
        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3 text-sm">
          <span className="text-muted">{t("updates.current", { version: settings.current })}</span>
          <button type="button" disabled={busy} onClick={() => void check()}
            className="rounded-full border border-border px-3 py-1.5 hover:bg-hover disabled:opacity-60">
            {t(busy ? "updates.checking" : "updates.check")}
          </button>
        </div>
        {status === "done" && <p role="status" className="mt-2 text-sm text-muted">
          {available ? t("updates.available", { version: available }) : t("updates.latest")}
        </p>}
        {(status === "failed" || status === "saveFailed") &&
          <p role="alert" className="mt-2 text-sm text-danger">{t(`updates.${status}`)}</p>}
      </Panel>
    </section>
  );
}
