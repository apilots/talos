import { useTranslation } from "react-i18next";
import { ComputerFacts } from "../ComputerFacts";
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
        <h2>{t("connectionsHub")}</h2>
        <p className="cmp-muted">{t("controlPlaneFacts")}</p>
      </div>
      <ComputerFacts className="cmp-facts" rows={[
        ["state", <span className="cmp-inline-status" role="status">
          <i className={`cmp-dot is-${status}`} aria-hidden="true" />{t(status)}
        </span>],
        ["endpoint", controlPlane ?? "—"],
        ["reportedService", reported?.service || null],
        ["authentication", typeof reported?.auth_enabled === "boolean" ? t(reported.auth_enabled ? "authenticationEnabled" : "disabled") : null],
        ["cloudAuthEndpoint", reported?.cloud_auth_url || null],
        ["serverTime", Number.isFinite(serverTime) ? formatTime(serverTime) : null],
        ["lastSuccessfulCheck", status === "offline" && lastSuccessfulCheck ? formatTime(lastSuccessfulCheck) : null],
      ]} />
    </>
  );
}
