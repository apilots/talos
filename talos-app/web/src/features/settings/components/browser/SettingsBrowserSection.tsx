import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { BrowserOperation, McpServerInfo } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { useBrowser, useEnvironmentKey, useSelectedComputerId } from "@/features/computers";
import { disablePlugin, enablePlugin, listManagedMcpPlugins } from "@/features/plugins/api";
import { isOfficialBrowserPlugin, pluginEnabled } from "@/features/plugins/lib/pluginDisplay";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";
import { SettingsStatusDot, SettingsSwitch } from "../SettingsRowControls";
import { BrowserPreferencesCard } from "./BrowserPreferencesCard";
import { BrowserTargetCard } from "./BrowserTargetCard";

export function SettingsBrowserSection({ canManageConfig }: { canManageConfig: boolean }) {
  const { t } = useTranslation("settings");
  const environmentKey = useEnvironmentKey();
  const nodeId = useSelectedComputerId();
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<unknown>(null);

  useEffect(() => {
    setActionError(null);
  }, [environmentKey, nodeId]);

  const browserQuery = useBrowser(nodeId);
  const pluginsQuery = useQuery({
    queryKey: ["talos", environmentKey, "settings", "browser-plugin", nodeId ?? "default"],
    queryFn: listManagedMcpPlugins,
  });
  const mcpQuery = useQuery({
    queryKey: ["talos", environmentKey, "settings", "browser-mcp", nodeId ?? "default"],
    queryFn: async () => {
      const servers: McpServerInfo[] = [];
      let cursor: string | undefined;
      do {
        const page = await getTalosClient(nodeId).mcp.list({ cursor, limit: 200 });
        servers.push(...page.data);
        cursor = page.nextCursor ?? undefined;
      } while (cursor);
      return servers;
    },
    refetchInterval: 3000,
  });

  const browserPlugin = pluginsQuery.data?.plugins.find((plugin) => isOfficialBrowserPlugin(plugin));
  const browser = browserQuery.data;
  const enabled = browser?.enabled ?? (browserPlugin ? pluginEnabled(browserPlugin) : false);
  const installId = browserPlugin && "install_id" in browserPlugin.status ? browserPlugin.status.install_id : null;
  const mcpConnection = installId
    ? mcpQuery.data?.find((server) => server.source.installId === installId)
    : undefined;
  const isPlainServer = browser?.host === "server" || (browser != null && browser.targets.length === 0);
  const isDesktop = browser?.host === "desktop";
  const selectedTarget = browser?.targets.find((target) => target.targetId === browser.selectedTargetId);
  const paused = browser?.control.owner.kind === "suspended";

  async function handleToggleEnabled(next: boolean) {
    if (!browserPlugin || !canManageConfig) return;
    setBusy(true);
    setActionError(null);
    try {
      if (next) await enablePlugin(browserPlugin);
      else await disablePlugin(browserPlugin);
      await Promise.all([pluginsQuery.refetch(), browserQuery.refetch(), mcpQuery.refetch()]);
    } catch (error) {
      setActionError(error);
      await Promise.all([pluginsQuery.refetch(), browserQuery.refetch()]);
    } finally {
      setBusy(false);
    }
  }

  async function handleOperate(operation: BrowserOperation) {
    if (!nodeId || !canManageConfig) return;
    setBusy(true);
    setActionError(null);
    try {
      await getTalosClient(nodeId).browser.operate({ operation });
      await browserQuery.refetch();
    } catch (error) {
      setActionError(error);
      await browserQuery.refetch();
    } finally {
      setBusy(false);
    }
  }

  const enableStatusLabel = !enabled
    ? t("browserPanel.disabled")
    : isPlainServer
      ? t("browserPanel.unavailableOnComputer")
      : mcpConnection
        ? t("browserPanel.enabledWithTools", { count: mcpConnection.toolCount })
        : t("browserPanel.enabled");
  const enableStatusTone = !enabled ? "default" : isPlainServer ? "warning" : "success";

  return (
    <div className="mx-auto max-w-[760px] space-y-8">
      <header className="space-y-2">
        <h2 className="text-2xl font-semibold tracking-tight text-ink">{t("browserPanel.title")}</h2>
        <p className="text-sm leading-6 text-muted">{t("browserPanel.detail")}</p>
      </header>

      {browserQuery.isLoading && !browser ? (
        <p className="text-sm text-muted">{t("browserPanel.loading")}</p>
      ) : null}
      {browserQuery.error || actionError ? (
        <p className="text-sm text-danger" role="alert">
          {userVisibleErrorMessage(actionError ?? browserQuery.error, t("browserPanel.loadError"))}
        </p>
      ) : null}

      <section className="overflow-hidden rounded-[1.05rem] border border-border/80 bg-card/45 divide-y divide-border/70">
        <div className="flex items-center justify-between gap-6 px-5 py-4">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2.5">
              <span className="text-sm font-medium text-ink">{t("browserPanel.enableTitle")}</span>
              <SettingsStatusDot label={enableStatusLabel} tone={enableStatusTone} />
            </div>
            <p className="mt-1 text-xs leading-5 text-muted">{t("browserPanel.enableDetail")}</p>
          </div>
          <SettingsSwitch
            ariaLabel={t("browserPanel.enableTitle")}
            checked={enabled}
            disabled={busy || !browserPlugin || !canManageConfig}
            onChange={(next) => void handleToggleEnabled(next)}
          />
        </div>

        {browser && !isPlainServer ? (
          <div
            className={cn(
              "flex flex-wrap items-center justify-between gap-4 px-5 py-4",
              !enabled && "pointer-events-none opacity-50",
            )}
          >
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2.5">
                <span className="text-sm font-medium text-ink">{t("browserPanel.controlTitle")}</span>
                <SettingsStatusDot
                  label={paused ? t("browserPanel.controlPaused") : t("browserPanel.controlReady")}
                  tone={paused ? "warning" : "success"}
                />
              </div>
              <p className="mt-1 text-xs leading-5 text-muted">
                {t(isDesktop ? "browserPanel.controlDetailDesktop" : "browserPanel.controlDetailServer")}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                className="h-8 px-3 text-xs"
                disabled={busy || !enabled || !canManageConfig}
                onClick={() =>
                  void handleOperate({
                    kind: paused ? "resume" : "pause",
                    expectedRevision: browser.control.revision,
                  })
                }
                type="button"
                variant="secondary"
              >
                {t(paused ? "browserPanel.resumeAgent" : "browserPanel.pauseAgent")}
              </Button>
              {isDesktop && selectedTarget?.kind === "managed" ? (
                <Button
                  className="h-8 px-3 text-xs"
                  disabled={busy || !enabled || !canManageConfig}
                  onClick={() => void handleOperate({ kind: "openLocal" })}
                  type="button"
                >
                  {t("browserPanel.openBrowser")}
                </Button>
              ) : null}
            </div>
          </div>
        ) : null}
      </section>

      {browser ? (
        <BrowserTargetCard
          browser={browser}
          busy={busy}
          canManageConfig={canManageConfig}
          onOperate={(operation) => void handleOperate(operation)}
        />
      ) : null}

      {isDesktop ? (
        <BrowserPreferencesCard canManageConfig={canManageConfig} nodeId={nodeId} />
      ) : null}
    </div>
  );
}
