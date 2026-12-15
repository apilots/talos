import type { AppProtocol } from "@talos/sdk-browser";
import { CheckCircle2, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";

export function SwarmEvidenceSummary({ evidence }: { evidence: AppProtocol.SwarmEvidence }) {
  const { t } = useTranslation("swarm");
  const passed = evidence.checks.filter((check) => check.passed).length;
  return (
    <div className="mt-3 space-y-2 border-t border-divider pt-2.5 text-xs">
      {evidence.checks.length > 0 ? (
        <div className="space-y-1">
          <p className="font-medium text-ink">
            {t("overview.checksPassed", { passed, total: evidence.checks.length })}
          </p>
          {evidence.checks.map((check) => (
            <div key={check.command} className="flex items-center gap-1.5 font-mono text-[11px]">
              {check.passed ? (
                <CheckCircle2 aria-hidden="true" className="shrink-0 text-success" size={12} />
              ) : (
                <XCircle aria-hidden="true" className="shrink-0 text-danger" size={12} />
              )}
              <span className="truncate">{check.command}</span>
            </div>
          ))}
        </div>
      ) : null}
      {evidence.landing ? (
        <p className="text-muted">
          {t("overview.landingStats", {
            files: evidence.landing.filesChanged,
            ins: evidence.landing.insertions,
            del: evidence.landing.deletions,
          })}
        </p>
      ) : null}
      {evidence.skippedChecks.length > 0 ? (
        <p className="text-warning">{t("overview.skippedChecks")}: {evidence.skippedChecks.join(", ")}</p>
      ) : null}
      {evidence.openBlockers.length > 0 ? (
        <p className="text-danger">{t("overview.openBlockers")}: {evidence.openBlockers.join(", ")}</p>
      ) : null}
      {evidence.totalTokens != null ? (
        <p className="tabular-nums text-muted">{t("overview.totalTokens", { count: evidence.totalTokens })}</p>
      ) : null}
    </div>
  );
}
