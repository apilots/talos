import { useTranslation } from "react-i18next";
import { ComputerFacts } from "../ComputerFacts";
import type { ConnectionsHubHealth } from "./connections-hub-health";

export function ComputerServiceDetails({ connectionsHub, health }: {
  connectionsHub?: string;
  health: ConnectionsHubHealth;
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
        <p className="cmp-muted">{t("connectionsHubFacts")}</p>
      </div>
      <ComputerFacts className="cmp-facts" rows={[
        ["state", <span className="cmp-inline-status" role="status">
          <i className={`cmp-dot is-${status}`} aria-hidden="true" />{t(status)}
        </span>],
        ["endpoint", connectionsHub ?? "—"],
        ["reportedService", reported?.service || null],
        ["authentication", typeof reported?.auth_enabled === "boolean" ? t(reported.auth_enabled ? "authenticationEnabled" : "disabled") : null],
        ["cloudAuthEndpoint", reported?.cloud_auth_url || null],
        ["serverTime", Number.isFinite(serverTime) ? formatTime(serverTime) : null],
        ["lastSuccessfulCheck", status === "offline" && lastSuccessfulCheck ? formatTime(lastSuccessfulCheck) : null],
      ]} />
    </>
  );
}
