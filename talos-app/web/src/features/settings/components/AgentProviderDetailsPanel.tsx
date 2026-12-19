import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";

type AgentAccountStatus = AppProtocol.AgentAccountStatus;
type AgentQuotaMeter = AppProtocol.AgentQuotaMeter;
type ModelInfo = AppProtocol.ModelInfo;

function formatResetCountdown(iso: string | null | undefined, zh: boolean): string | null {
  if (!iso) return null;
  const target = Date.parse(iso);
  if (Number.isNaN(target)) return iso;
  const diffMs = target - Date.now();
  if (diffMs <= 60_000) return zh ? "即将重置" : "soon";
  const totalMinutes = Math.floor(diffMs / 60_000);
  const days = Math.floor(totalMinutes / (60 * 24));
  const hours = Math.floor((totalMinutes % (60 * 24)) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) return zh ? `${days} 天 ${hours} 小时` : `${days}d ${hours}h`;
  if (hours > 0) return zh ? `${hours} 小时 ${minutes} 分钟` : `${hours}h ${minutes}m`;
  return zh ? `${minutes} 分钟` : `${minutes}m`;
}

function formatWindowLabel(raw: string | null | undefined, t: (k: string) => string, zh: boolean): string {
  const key = (raw ?? "").trim();
  const upper = key.toUpperCase();
  if (key === "weekly" || upper === "P7D" || upper === "P1W") return t("quotaWindow.weekly");
  if (key === "5h" || upper === "PT5H") return t("quotaWindow.5h");
  if (key === "daily" || upper === "P1D") return t("quotaWindow.daily");
  if (key === "monthly" || upper === "P30D" || upper === "P1M") return t("quotaWindow.monthly");
  const hoursMatch = /^PT(\d+)H$/.exec(upper);
  if (hoursMatch) return zh ? `${hoursMatch[1]} 小时限额` : `${hoursMatch[1]}-hour limit`;
  const daysMatch = /^P(\d+)D$/.exec(upper);
  if (daysMatch) return zh ? `${daysMatch[1]} 天限额` : `${daysMatch[1]}-day limit`;
  return key;
}

function isDisplayableMeter(meter: AgentQuotaMeter): boolean {
  return Boolean(
    meter.window?.trim() ||
    meter.disabled ||
    meterRemainingPercent(meter) !== null ||
    meter.resetsAt?.trim(),
  );
}

function meterRemainingPercent(meter: AgentQuotaMeter): number | null {
  if (meter.remaining != null && meter.limit != null && meter.limit > 0) {
    return Math.max(0, Math.min(100, Math.round((meter.remaining / meter.limit) * 100)));
  }
  if (meter.used != null && meter.limit != null && meter.limit > 0) {
    return Math.max(0, Math.min(100, Math.round(((meter.limit - meter.used) / meter.limit) * 100)));
  }
  if (meter.usedPercent != null) {
    return Math.max(0, Math.min(100, Math.round(100 - meter.usedPercent)));
  }
  return null;
}

function effortLabel(effort: string): string {
  if (effort === "xhigh") return "XHigh";
  return effort.charAt(0).toUpperCase() + effort.slice(1);
}

export function AgentProviderDetailsPanel({
  accountStatus,
  models,
}: {
  accountStatus?: AgentAccountStatus | null;
  models: ModelInfo[];
}) {
  const { t, i18n } = useTranslation("agents");
  const zh = i18n.language.startsWith("zh");
  const auth = accountStatus?.authentication ?? null;
  const billing = accountStatus?.billingMode ?? null;
  const rawPools = accountStatus?.quota ?? null;
  const visiblePools = rawPools
    ? rawPools
      .map(pool => ({ ...pool, meters: pool.meters.filter(isDisplayableMeter) }))
      .filter(pool => pool.meters.length > 0 || Boolean(pool.name))
    : null;

  return <div className="space-y-4">
    <div className="rounded-xl border border-border bg-card p-4 text-sm space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="font-medium text-ink">{t("accountUsage")}</span>
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          {billing && <span className="rounded-full border border-border bg-surface px-2.5 py-0.5 text-ink">
            {t(`billingMode.${billing}`)}
          </span>}
          {auth && auth !== "unknown" && <span className="rounded-full border border-border bg-surface px-2.5 py-0.5 text-muted">
            {t(`authState.${auth}`)}
          </span>}
        </div>
      </div>

      {billing === "apiKey" && (!visiblePools || visiblePools.length === 0) ? (
        <p className="text-xs text-muted">{t("apiModeNoQuota")}</p>
      ) : rawPools === null ? (
        <p className="text-xs text-muted">{t("quotaUnsupported")}</p>
      ) : !visiblePools || visiblePools.length === 0 ? (
        <p className="text-xs text-muted">{t("noQuota")}</p>
      ) : (
        <div className="space-y-3">
          {visiblePools.map((pool, poolIdx) => (
            <div key={pool.name ?? poolIdx} className="space-y-2 rounded-lg border border-border/70 bg-background/50 p-3">
              {pool.name && (
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-ink">{pool.name}</span>
                  {pool.state && (
                    <span className={`text-xs ${pool.state === "exhausted" ? "text-danger" : "text-muted"}`}>
                      {t(`quotaState.${pool.state}`)}
                    </span>
                  )}
                </div>
              )}
              <div className="space-y-2.5">
                {pool.meters.map((meter, meterIdx) => {
                  const windowLabel = formatWindowLabel(meter.window, t, zh);
                  const remainingPct = meterRemainingPercent(meter);
                  const countdown = formatResetCountdown(meter.resetsAt, zh);
                  const barColor = remainingPct === 0
                    ? "bg-danger"
                    : remainingPct !== null && remainingPct < 15
                      ? "bg-warning"
                      : "bg-emerald-500";
                  return (
                    <div key={`${meter.window ?? ""}-${meterIdx}`} className="space-y-1">
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className={meter.disabled ? "text-muted" : "text-ink"}>{windowLabel}</span>
                        {meter.disabled ? (
                          <span className="text-muted">{t("quotaNotApplicable")}</span>
                        ) : remainingPct !== null ? (
                          <span className="font-medium tabular-nums text-ink">
                            {t("percentRemaining", { value: remainingPct })}
                          </span>
                        ) : null}
                      </div>
                      {!meter.disabled && remainingPct !== null && (
                        <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface">
                          <div className={`h-full rounded-full transition-all ${barColor}`} style={{ width: `${remainingPct}%` }} />
                        </div>
                      )}
                      {countdown && !meter.disabled && (
                        <p className="text-[11px] text-muted">{t("resetsIn", { duration: countdown })}</p>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>

    {models.length > 0 && (
      <div className="rounded-xl border border-border bg-card p-4 text-sm space-y-2.5">
        <div className="flex items-center justify-between">
          <span className="font-medium text-ink">{t("discoveredModels")}</span>
          <span className="text-xs text-muted">{models.length}</span>
        </div>
        <div className="divide-y divide-border/60">
          {models.map(item => {
            const efforts = item.selection_capabilities.reasoning_efforts ?? item.reasoning_efforts ?? [];
            const fast = Boolean(item.selection_capabilities.fast);
            return (
              <div key={`${item.provider}:${item.id}`} className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0">
                <span className="text-xs font-medium text-ink">{item.name || item.id}</span>
                <div className="flex flex-wrap items-center gap-1">
                  {efforts.length > 0 ? efforts.map(effort => (
                    <span key={effort} className="rounded-md bg-surface px-1.5 py-0.5 text-[11px] text-muted">
                      {effortLabel(effort)}
                    </span>
                  )) : (
                    <span className="text-[11px] text-muted">{t("noReasoningEfforts")}</span>
                  )}
                  {fast && (
                    <span className="rounded-md border border-border bg-background px-1.5 py-0.5 text-[11px] font-medium text-ink">
                      {t("fastSupported")}
                    </span>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    )}
  </div>;
}
