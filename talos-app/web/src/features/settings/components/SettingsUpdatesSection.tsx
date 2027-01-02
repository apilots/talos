import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { UpdateChannel, UpdateSettings } from "../../../../../shared/desktop-updates";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { Panel } from "@/shared/ui/Panel";
import { selectionClasses } from "@/shared/ui/controlStyles";

export function SettingsUpdatesSection() {
  const { t } = useTranslation("settings");
  const updates = getDesktopBridge()?.updates;
  const [settings, setSettings] = useState<UpdateSettings | null>();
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

  if (!settings && status === "saveFailed") return <p role="alert">{t("updates.saveFailed")}</p>;
  if (!updates || settings === null) return <p className="text-sm text-muted">{t("updates.unavailable")}</p>;
  if (!settings) return <p role="status" className="text-sm text-muted">{t("common:loading")}</p>;

  const busy = status === "checking";
  return (
    <Panel className="border-border/80 bg-card/[0.82] px-6 py-2">
      <div className="flex flex-wrap items-center justify-between gap-3 py-4 text-sm">
        <span className="font-medium text-ink">{t("updates.current", { version: settings.current })}</span>
        <button type="button" disabled={busy} onClick={() => void check()}
          className="rounded-full border border-border px-3 py-1.5 hover:bg-hover disabled:opacity-60">
          {t(busy ? "updates.checking" : "updates.check")}
        </button>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border py-4">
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
      {status === "done" && <p role="status" className="pb-4 text-sm text-muted">
        {available ? t("updates.available", { version: available }) : t("updates.latest")}
      </p>}
      {(status === "failed" || status === "saveFailed") &&
        <p role="alert" className="pb-4 text-sm text-danger">{t(`updates.${status}`)}</p>}
    </Panel>
  );
}
