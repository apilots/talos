import type { BrowserOperation, BrowserSnapshot } from "@talos/sdk-browser";
import { Globe2, Loader2, Monitor, PanelTop } from "lucide-react";
import { useTranslation } from "react-i18next";

import { apiErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { selectionClasses } from "@/shared/ui/controlStyles";

export function BrowserTargetCard({
  browser,
  busy,
  canManageConfig,
  onOperate,
}: {
  browser: BrowserSnapshot;
  busy: boolean;
  canManageConfig: boolean;
  onOperate: (operation: BrowserOperation) => void;
}) {
  const { t } = useTranslation("settings");
  const disabled = busy || !browser.enabled || !canManageConfig;
  const selected = browser.targets.find((target) => target.targetId === browser.selectedTargetId);

  return (
    <section className={cn("space-y-3", !browser.enabled && "opacity-60")}>
      <h3 className="text-sm font-semibold text-ink">{t("browserPanel.targetHeading")}</h3>
      {browser.targets.length === 0 ? (
        <div className="rounded-[1.05rem] border border-border/80 bg-card/45 px-5 py-4 text-xs leading-6 text-muted">
          <div className="text-sm font-medium text-ink">{t("browserPanel.unavailableTitle")}</div>
          <p className="mt-1">{t("browserPanel.unavailableDetail")}</p>
        </div>
      ) : (
        <>
          <fieldset className="min-w-0" disabled={disabled}>
            <div className="overflow-hidden rounded-[1.05rem] border border-border/80 bg-card/45 divide-y divide-border/70">
              {browser.targets.map((target) => {
                const chosen = browser.selectedTargetId === target.targetId;
                const Icon =
                  target.kind === "connected"
                    ? Globe2
                    : browser.host === "desktop"
                      ? PanelTop
                      : Monitor;
                const badgeTone =
                  !browser.enabled
                    ? "default"
                    : target.readiness.status === "ready"
                      ? "success"
                      : target.readiness.status === "unavailable"
                        ? "danger"
                        : "default";
                const readinessKey = !browser.enabled
                  ? "stopped"
                  : target.readiness.status === "ready"
                    ? "ready"
                    : target.readiness.status === "unavailable"
                      ? "unavailable"
                      : "notConnected";
                return (
                  <label
                    className={cn(
                      "flex items-start gap-3.5 px-5 py-4 text-sm transition-colors hover:bg-hover/60",
                      chosen && selectionClasses.selected,
                      disabled ? "cursor-default" : "cursor-pointer",
                    )}
                    key={target.targetId}
                  >
                    <input
                      checked={chosen}
                      className="mt-1 accent-brand"
                      name="settings-browser-target"
                      onChange={() =>
                        onOperate({
                          kind: "selectTarget",
                          targetId: target.targetId,
                          expectedRevision: browser.control.revision,
                        })
                      }
                      type="radio"
                    />
                    <div className="min-w-0 flex-1 space-y-1.5">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-2 font-medium text-ink">
                          <Icon aria-hidden="true" className="shrink-0 text-muted" size={15} />
                          {t(
                            target.kind === "connected"
                              ? "browserPanel.targetConnected"
                              : "browserPanel.targetManaged",
                          )}
                        </span>
                        <Badge className="shrink-0 px-2 py-0.5 normal-case tracking-normal" tone={badgeTone}>
                          {t(`browserPanel.readiness.${readinessKey}`)}
                        </Badge>
                      </div>
                      <p className="text-xs leading-5 text-muted">
                        {t(
                          target.kind === "connected"
                            ? "browserPanel.targetConnectedDetail"
                            : browser.host === "desktop"
                              ? "browserPanel.targetManagedDesktopDetail"
                              : "browserPanel.targetManagedServerDetail",
                        )}
                      </p>
                    </div>
                  </label>
                );
              })}
            </div>
          </fieldset>

          {selected?.readiness.status === "unavailable" ? (
            <p className="text-xs text-danger" role="alert">
              {apiErrorMessage(selected.readiness.error)}
            </p>
          ) : null}

          {selected?.kind === "connected" ? (
            <div className="space-y-3 rounded-[1.05rem] border border-border/80 bg-card/45 px-5 py-4">
              <details className="text-xs text-muted">
                <summary className="cursor-pointer font-medium text-ink">
                  {t("browserPanel.chromeRequirements")}
                </summary>
                <p className="mt-2 break-words leading-5">{t("browserPanel.chromeHelp")}</p>
              </details>
              <div>
                <Button
                  className="h-8 px-3 text-xs"
                  disabled={disabled}
                  onClick={() =>
                    onOperate({
                      kind: selected.readiness.status === "ready" ? "disconnect" : "connect",
                      expectedRevision: browser.control.revision,
                    })
                  }
                  type="button"
                  variant="secondary"
                >
                  {busy ? (
                    <Loader2 aria-hidden="true" className="mr-1.5 animate-spin motion-reduce:animate-none" size={13} />
                  ) : null}
                  {t(
                    selected.readiness.status === "ready"
                      ? "browserPanel.disconnectChrome"
                      : "browserPanel.connectChrome",
                  )}
                </Button>
              </div>
            </div>
          ) : null}
        </>
      )}
    </section>
  );
}
