import { useEffect, useState } from "react";
import type { BrowserLinkOpenDestination, BrowserPreferencesConfig } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { useEnvironmentKey, useLocalComputer } from "@/features/computers";
import { clearDesktopBrowsingData } from "@/features/web-preview/desktop-browser";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { setDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import { Button } from "@/shared/ui/Button";
import { updateBrowserConfig } from "../../api";
import { browserConfigQueryKey, useBrowserConfigQuery } from "../../hooks/useSettingsConfigQueries";
import {
  SettingsConfigPanelMessage,
  SettingsConfigSaveFooter,
  SettingsNativeSelect,
  useServerConfigEditor,
} from "../provider-config/SettingsProviderConfigPrimitives";
import { SettingsConfirmDialog, SettingsSwitch } from "../SettingsRowControls";
import { BrowserImportButton } from "./BrowserImportButton";

export function BrowserPreferencesCard({
  canManageConfig,
  nodeId,
}: {
  canManageConfig: boolean;
  nodeId?: string;
}) {
  const { t } = useTranslation(["settings", "common"]);
  const environmentKey = useEnvironmentKey();
  const localComputer = useLocalComputer();
  const isLocalDesktop = Boolean(
    getDesktopBridge()
    && (!nodeId || nodeId === "local" || (localComputer.nodeId && nodeId === localComputer.nodeId)),
  );
  const query = useBrowserConfigQuery(nodeId, canManageConfig && Boolean(nodeId), isLocalDesktop);
  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor({
    serverConfig: query.data?.config,
    queryKey: browserConfigQueryKey(environmentKey, nodeId),
    mutationFn: (config: BrowserPreferencesConfig) => updateBrowserConfig(config, nodeId),
    onAfterSave: (updated) => {
      if (isLocalDesktop) setDesktopBrowserPreferences(updated.config);
    },
  });
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [clearFeedback, setClearFeedback] = useState<{ tone: "ok" | "error"; text: string } | null>(null);

  useEffect(() => {
    setConfirmClear(false);
    setClearFeedback(null);
  }, [environmentKey, nodeId]);

  if (!canManageConfig) return null;

  const destinationOptions: Array<{ value: BrowserLinkOpenDestination; label: string }> = [
    { value: "in_app", label: t("settings:browserPanel.destinationInApp") },
    { value: "system_browser", label: t("settings:browserPanel.destinationSystemBrowser") },
  ];

  async function handleClearBrowsingData() {
    if (!isLocalDesktop || !canManageConfig) return;
    setClearing(true);
    setClearFeedback(null);
    try {
      await clearDesktopBrowsingData();
      setConfirmClear(false);
      setClearFeedback({ tone: "ok", text: t("settings:browserPanel.clearBrowsingDataSuccess") });
    } catch (error) {
      setConfirmClear(false);
      setClearFeedback({
        tone: "error",
        text: userVisibleErrorMessage(error, t("settings:browserPanel.clearBrowsingDataError")),
      });
    } finally {
      setClearing(false);
    }
  }

  return (
    <section className="space-y-3">
      <div className="flex items-center justify-between gap-3">
        <h3 className="text-sm font-semibold text-ink">{t("settings:browserPanel.preferencesHeading")}</h3>
        {isLocalDesktop && canManageConfig ? <BrowserImportButton /> : null}
      </div>

      {query.isLoading ? (
        <SettingsConfigPanelMessage tone="muted">
          {t("settings:browserPanel.loading")}
        </SettingsConfigPanelMessage>
      ) : query.error ? (
        <SettingsConfigPanelMessage tone="error">
          {userVisibleErrorMessage(query.error, t("settings:browserPanel.loadError"))}
        </SettingsConfigPanelMessage>
      ) : draft ? (
        <div className="rounded-[1.05rem] border border-border/80 bg-card/45 px-5 py-1">
          <div className="divide-y divide-border/70">
            <div className="flex flex-wrap items-center justify-between gap-4 py-4">
              <div className="min-w-0 flex-1">
                <div className="text-sm font-medium text-ink">{t("settings:browserPanel.linkOpenTitle")}</div>
                <p className="mt-0.5 text-xs text-muted">{t("settings:browserPanel.linkOpenDetail")}</p>
              </div>
              <SettingsNativeSelect
                ariaLabel={t("settings:browserPanel.linkOpenTitle")}
                disabled={!canManageConfig}
                onChange={(value) => setDraft({ ...draft, link_open_destination: value })}
                options={destinationOptions}
                value={draft.link_open_destination}
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-4 py-4">
              <div className="min-w-0 flex-1">
                <div className="text-sm font-medium text-ink">{t("settings:browserPanel.localUrlOpenTitle")}</div>
                <p className="mt-0.5 text-xs text-muted">{t("settings:browserPanel.localUrlOpenDetail")}</p>
              </div>
              <SettingsNativeSelect
                ariaLabel={t("settings:browserPanel.localUrlOpenTitle")}
                disabled={!canManageConfig}
                onChange={(value) => setDraft({ ...draft, local_url_open_destination: value })}
                options={destinationOptions}
                value={draft.local_url_open_destination}
              />
            </div>

            <div className="flex items-center justify-between gap-4 py-4">
              <div className="min-w-0 flex-1">
                <div className="text-sm font-medium text-ink">{t("settings:browserPanel.showFullUrlTitle")}</div>
                <p className="mt-0.5 text-xs text-muted">{t("settings:browserPanel.showFullUrlDetail")}</p>
              </div>
              <SettingsSwitch
                ariaLabel={t("settings:browserPanel.showFullUrlTitle")}
                checked={draft.show_full_url}
                disabled={!canManageConfig}
                onChange={(checked) => setDraft({ ...draft, show_full_url: checked })}
              />
            </div>

            {isLocalDesktop ? (
              <div className="flex flex-wrap items-center justify-between gap-4 py-4">
                <div className="min-w-0 flex-1">
                  <div className="text-sm font-medium text-ink">{t("settings:browserPanel.browsingDataTitle")}</div>
                  <p className="mt-0.5 text-xs text-muted">{t("settings:browserPanel.browsingDataDetail")}</p>
                  {clearFeedback ? (
                    <p
                      className={clearFeedback.tone === "error" ? "mt-1.5 text-xs text-danger" : "mt-1.5 text-xs text-muted"}
                      role={clearFeedback.tone === "error" ? "alert" : "status"}
                    >
                      {clearFeedback.text}
                    </p>
                  ) : null}
                </div>
                <Button
                  className="h-8 px-3 text-xs"
                  disabled={!canManageConfig || clearing || !getDesktopBridge()?.browserWorkspace}
                  onClick={() => setConfirmClear(true)}
                  type="button"
                  variant="secondary"
                >
                  {clearing
                    ? t("settings:browserPanel.clearingBrowsingData")
                    : t("settings:browserPanel.clearBrowsingData")}
                </Button>
              </div>
            ) : null}
          </div>

          <div className="pb-4">
            <SettingsConfigSaveFooter
              dirty={canManageConfig ? isDirty : false}
              error={mutation.error}
              onSave={() => mutation.mutate(draft)}
              pending={mutation.isPending}
              saveLabel={t("settings:browserPanel.saveChanges")}
              savingLabel={t("settings:browserPanel.saving")}
              unsavedLabel={t("settings:browserPanel.unsavedChanges")}
            >
              <span className="text-xs text-muted">{t("settings:browserPanel.saveHint")}</span>
            </SettingsConfigSaveFooter>
            {canManageConfig && isDirty && query.data?.config ? (
              <div className="mt-2 flex justify-end">
                <Button
                  className="h-8 px-3 text-xs"
                  onClick={() => setDraft(query.data.config)}
                  type="button"
                  variant="ghost"
                >
                  {t("settings:browserPanel.reset")}
                </Button>
              </div>
            ) : null}
          </div>
        </div>
      ) : null}

      <SettingsConfirmDialog
        body={t("settings:browserPanel.clearConfirmBody")}
        cancelLabel={t("common:cancel")}
        confirmLabel={t("settings:browserPanel.clearConfirmAction")}
        onCancel={() => setConfirmClear(false)}
        onConfirm={() => void handleClearBrowsingData()}
        open={confirmClear}
        pending={clearing}
        title={t("settings:browserPanel.clearConfirmTitle")}
      />
    </section>
  );
}
