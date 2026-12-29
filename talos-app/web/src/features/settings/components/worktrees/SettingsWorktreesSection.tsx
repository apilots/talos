import { useEffect, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { WorktreeConfig, WorktreeInventoryItem } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { useEnvironmentKey, useSelectedComputerId } from "@/features/computers";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { removeWorktreeInventory, updateWorktreeConfig } from "../../api";
import {
  useWorktreeConfigQuery,
  useWorktreeInventoryQuery,
  worktreeConfigQueryKey,
  worktreeInventoryQueryKey,
} from "../../hooks/useSettingsConfigQueries";
import {
  SettingsConfigPanelMessage,
  SettingsConfigSaveFooter,
  useServerConfigEditor,
} from "../provider-config/SettingsProviderConfigPrimitives";
import { SettingsSwitch } from "../SettingsRowControls";
import { WorktreeInventoryList } from "./WorktreeInventoryList";

export function SettingsWorktreesSection() {
  const { t } = useTranslation("settings");
  const environmentKey = useEnvironmentKey();
  const nodeId = useSelectedComputerId();
  const queryClient = useQueryClient();
  const configQuery = useWorktreeConfigQuery(nodeId);
  const inventoryQuery = useWorktreeInventoryQuery(nodeId);
  const [removeNotice, setRemoveNotice] = useState<string | null>(null);

  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor({
    serverConfig: configQuery.data?.config,
    queryKey: worktreeConfigQueryKey(environmentKey, nodeId),
    mutationFn: (config: WorktreeConfig) => updateWorktreeConfig(config, nodeId),
  });

  const removeMutation = useMutation({
    mutationFn: (item: WorktreeInventoryItem) => removeWorktreeInventory(item.checkout, nodeId),
    onMutate: () => setRemoveNotice(null),
    onSuccess: async () => {
      setRemoveNotice(t("worktreesPanel.removeSuccess"));
      await queryClient.invalidateQueries({
        queryKey: worktreeInventoryQueryKey(environmentKey, nodeId),
      });
    },
  });
  const resetRemoveMutation = removeMutation.reset;

  useEffect(() => {
    setRemoveNotice(null);
    resetRemoveMutation();
  }, [environmentKey, nodeId, resetRemoveMutation]);

  const askBeforeDelete = configQuery.data?.config.ask_before_delete ?? true;
  const defaultRootPlaceholder = inventoryQuery.data?.defaultRoot ?? "";

  return (
    <div className="mx-auto max-w-[760px] space-y-8">
      <header className="space-y-2">
        <h2 className="text-2xl font-semibold tracking-tight text-ink">{t("worktreesPanel.title")}</h2>
        <p className="text-sm leading-6 text-muted">{t("worktreesPanel.detail")}</p>
      </header>

      <section className="space-y-3">
        <h3 className="text-sm font-semibold text-ink">{t("worktreesPanel.creationHeading")}</h3>

        {configQuery.isLoading ? (
          <SettingsConfigPanelMessage tone="muted">{t("worktreesPanel.loading")}</SettingsConfigPanelMessage>
        ) : configQuery.error || !draft ? (
          <SettingsConfigPanelMessage tone="error">
            {userVisibleErrorMessage(configQuery.error, t("worktreesPanel.loadError"))}
          </SettingsConfigPanelMessage>
        ) : (
          <div className="rounded-[1.05rem] border border-border/80 bg-card/45 px-5 py-1">
            <div className="divide-y divide-border/70">
              <div className="flex flex-wrap items-start justify-between gap-4 py-4">
                <div className="min-w-0 flex-1">
                  <label className="block text-sm font-medium text-ink" htmlFor="wt-root">
                    {t("worktreesPanel.rootTitle")}
                  </label>
                  <p className="mt-0.5 text-xs text-muted">{t("worktreesPanel.rootDetail")}</p>
                </div>
                <Input
                  className="h-9 w-full font-mono text-xs sm:w-72"
                  id="wt-root"
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      root: event.target.value.trim().length > 0 ? event.target.value : null,
                    })
                  }
                  placeholder={defaultRootPlaceholder}
                  value={draft.root ?? ""}
                />
              </div>

              <div className="flex items-center justify-between gap-4 py-4">
                <div className="min-w-0 flex-1">
                  <div className="text-sm font-medium text-ink">
                    {t("worktreesPanel.fetchBeforeCreateTitle")}
                  </div>
                  <p className="mt-0.5 text-xs text-muted">
                    {t("worktreesPanel.fetchBeforeCreateDetail")}
                  </p>
                </div>
                <SettingsSwitch
                  ariaLabel={t("worktreesPanel.fetchBeforeCreateTitle")}
                  checked={draft.fetch_before_create}
                  onChange={(checked) => setDraft({ ...draft, fetch_before_create: checked })}
                />
              </div>

              <div className="flex items-center justify-between gap-4 py-4">
                <div className="min-w-0 flex-1">
                  <div className="text-sm font-medium text-ink">
                    {t("worktreesPanel.askBeforeDeleteTitle")}
                  </div>
                  <p className="mt-0.5 text-xs text-muted">
                    {t("worktreesPanel.askBeforeDeleteDetail")}
                  </p>
                </div>
                <SettingsSwitch
                  ariaLabel={t("worktreesPanel.askBeforeDeleteTitle")}
                  checked={draft.ask_before_delete}
                  onChange={(checked) => setDraft({ ...draft, ask_before_delete: checked })}
                />
              </div>
            </div>

            <div className="pb-4">
              <SettingsConfigSaveFooter
                dirty={isDirty}
                error={mutation.error}
                onSave={() => mutation.mutate(draft)}
                pending={mutation.isPending}
                saveLabel={t("worktreesPanel.saveChanges")}
                savingLabel={t("worktreesPanel.saving")}
                unsavedLabel={t("worktreesPanel.unsavedChanges")}
              >
                <span className="text-xs text-muted">{t("worktreesPanel.saveHint")}</span>
              </SettingsConfigSaveFooter>
              {isDirty && configQuery.data?.config ? (
                <div className="mt-2 flex justify-end">
                  <Button
                    className="h-8 px-3 text-xs"
                    onClick={() => setDraft(configQuery.data.config)}
                    type="button"
                    variant="ghost"
                  >
                    {t("worktreesPanel.reset")}
                  </Button>
                </div>
              ) : null}
            </div>
          </div>
        )}
      </section>

      <WorktreeInventoryList
        askBeforeDelete={askBeforeDelete}
        error={inventoryQuery.error}
        key={`${environmentKey}:${nodeId ?? ""}`}
        loading={inventoryQuery.isLoading}
        onRefresh={() => void inventoryQuery.refetch()}
        onRemove={(item) => removeMutation.mutate(item)}
        refreshing={inventoryQuery.isFetching}
        removeError={removeMutation.error}
        removeNotice={removeNotice}
        removingCheckout={removeMutation.isPending ? removeMutation.variables?.checkout ?? null : null}
        repos={inventoryQuery.data?.repos ?? []}
      />
    </div>
  );
}
