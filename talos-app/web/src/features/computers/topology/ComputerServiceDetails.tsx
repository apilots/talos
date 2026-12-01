import { useTranslation } from "react-i18next";
import type { ControlPlaneHealth } from "./control-plane-health";

export function ComputerServiceDetails({ controlPlane, health }: {
  controlPlane?: string;
  health: ControlPlaneHealth;
}) {
  const { t, i18n } = useTranslation("computers");
  const { reported, status, lastSuccessfulCheck } = health;
  const serverTime = reported?.timestamp ? Date.parse(reported.timestamp) : NaN;
  const formatTime = (time: number) => new Date(time).toLocaleString(i18n.language);
  return (
    <>
      <div className="cmp-inspector-heading">
        <span className="cmp-eyebrow">{t("fixedService")}</span>
        <h2>Talos Control Plane</h2>
        <p className="cmp-muted">{t("controlPlaneFacts")}</p>
      </div>
      <dl className="cmp-facts">
        <div>
          <dt>{t("state")}</dt>
          <dd>
            <span className="cmp-inline-status" role="status">
              <i className={`cmp-dot is-${status}`} aria-hidden="true" />
              {t(status)}
            </span>
          </dd>
        </div>
        <div>
          <dt>{t("endpoint")}</dt>
          <dd>{controlPlane ?? "—"}</dd>
        </div>
        {reported?.service ? <div><dt>{t("reportedService")}</dt><dd>{reported.service}</dd></div> : null}
        {typeof reported?.auth_enabled === "boolean" ? (
          <div><dt>{t("authentication")}</dt><dd>{t(reported.auth_enabled ? "authenticationEnabled" : "disabled")}</dd></div>
        ) : null}
        {reported?.cloud_auth_url ? <div><dt>{t("cloudAuthEndpoint")}</dt><dd>{reported.cloud_auth_url}</dd></div> : null}
        {Number.isFinite(serverTime) ? <div><dt>{t("serverTime")}</dt><dd>{formatTime(serverTime)}</dd></div> : null}
        {status === "offline" && lastSuccessfulCheck ? (
          <div><dt>{t("lastSuccessfulCheck")}</dt><dd>{formatTime(lastSuccessfulCheck)}</dd></div>
        ) : null}
      </dl>
    </>
  );
}
