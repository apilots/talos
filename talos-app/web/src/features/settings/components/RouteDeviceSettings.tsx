import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { deviceRegistration } from "@/shared/api/device-registration";
import type { SettingsPageState } from "../hooks/useSettingsPage";

export function RouteDeviceSettings({ connection }: Pick<SettingsPageState, "connection">) {
  const device = useMemo(() => deviceRegistration(connection), [connection]);
  if (!device) return null;
  return <RouteDevice key={device.scope} device={device} />;
}

function RouteDevice({ device }: { device: NonNullable<ReturnType<typeof deviceRegistration>> }) {
  const { t } = useTranslation("settings");
  const [approval, setApproval] = useState("");
  const [hosts, setHosts] = useState("");
  const [status, setStatus] = useState<"saved" | "error" | "saving">();
  useEffect(() => {
    let active = true;
    void device.load().then(value => {
      if (!active) return;
      setApproval(value.approval);
      setHosts(value.hosts);
    }, () => { if (active) setStatus("error"); });
    return () => { active = false; };
  }, [device]);
  async function save() {
    setStatus("saving");
    try {
      setStatus(await device.save(hosts) ? "saved" : undefined);
    } catch {
      setStatus("error");
    }
  }
  return <details className="mx-auto my-4 max-w-[760px] rounded-lg border border-border p-4 text-sm">
    <summary className="cursor-pointer font-medium">{t("routeDevice.title")}</summary>
    {approval && <>
      <p className="my-2 text-muted">{t("routeDevice.approval")}</p>
      <code className="block select-all break-all rounded bg-hover p-2">{approval}</code>
      <label className="mt-4 block">{t("routeDevice.hosts")}
        {device.editor === "text" && <textarea className="mt-2 block w-full rounded border border-border bg-transparent p-2 font-mono" rows={4}
          value={hosts} spellCheck={false} onChange={event => { setHosts(event.target.value); setStatus(undefined); }} />}
      </label>
      <button type="button" className="mt-2 rounded bg-brand px-3 py-1 text-white" disabled={status === "saving"}
        onClick={() => void save()}>{t(device.editor === "file" ? "routeDevice.import" : "routeDevice.save")}</button>
    </>}
    {status && <p role="status" className="mt-2">{t(`routeDevice.${status}`)}</p>}
  </details>;
}
