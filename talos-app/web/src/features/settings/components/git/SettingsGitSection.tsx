import type { GitConfig, GitPrMergeMethod } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { useEnvironmentKey, useSelectedComputerId } from "@/features/computers";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { updateGitConfig } from "../../api";
import { gitConfigQueryKey, useGitConfigQuery } from "../../hooks/useSettingsConfigQueries";
import {
  SettingsConfigPanelMessage,
  SettingsConfigSaveFooter,
  useServerConfigEditor,
} from "../provider-config/SettingsProviderConfigPrimitives";
import { SettingsSwitch } from "../SettingsRowControls";
import { GitInstructionField } from "./GitInstructionField";

const MERGE_METHODS: GitPrMergeMethod[] = ["merge", "squash", "rebase"];

export function SettingsGitSection() {
  const { t } = useTranslation("settings");
  const environmentKey = useEnvironmentKey();
  const nodeId = useSelectedComputerId();
  const query = useGitConfigQuery(nodeId);
  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor({
    serverConfig: query.data?.config,
    queryKey: gitConfigQueryKey(environmentKey, nodeId),
    mutationFn: (config: GitConfig) => updateGitConfig(config, nodeId),
  });

  if (query.isLoading) {
    return (
      <div className="mx-auto max-w-[760px] space-y-6">
        <GitHeader />
        <SettingsConfigPanelMessage tone="muted">{t("gitPanel.loading")}</SettingsConfigPanelMessage>
      </div>
    );
  }
  if (query.error || !draft) {
    return (
      <div className="mx-auto max-w-[760px] space-y-6">
        <GitHeader />
        <SettingsConfigPanelMessage tone="error">
          {userVisibleErrorMessage(query.error, t("gitPanel.loadError"))}
        </SettingsConfigPanelMessage>
      </div>
    );
  }

  const previewBranch = `${draft.branch_prefix || ""}fix-payment-tests`;

  return (
    <div className="mx-auto max-w-[760px] space-y-8">
      <GitHeader />

      <section className="rounded-[1.05rem] border border-border/80 bg-card/45 px-5 py-1">
        <div className="divide-y divide-border/70">
          <div className="flex flex-wrap items-start justify-between gap-4 py-4">
            <div className="min-w-0 flex-1">
              <label className="block text-sm font-medium text-ink" htmlFor="git-branch-prefix">
                {t("gitPanel.branchPrefixTitle")}
              </label>
              <p className="mt-0.5 text-xs text-muted">
                {t("gitPanel.branchPrefixDetail")}{" "}
                <code className="rounded bg-background px-1.5 py-0.5 font-mono text-ink">
                  {previewBranch}
                </code>
              </p>
            </div>
            <Input
              className="h-9 w-full font-mono text-xs sm:w-52"
              id="git-branch-prefix"
              onChange={(event) => setDraft({ ...draft, branch_prefix: event.target.value })}
              placeholder={t("gitPanel.branchPrefixPlaceholder")}
              value={draft.branch_prefix}
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-4 py-4">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-ink">{t("gitPanel.mergeMethodTitle")}</div>
              <p className="mt-0.5 text-xs text-muted">{t("gitPanel.mergeMethodDetail")}</p>
            </div>
            <div
              aria-label={t("gitPanel.mergeMethodTitle")}
              className="inline-flex rounded-full border border-border bg-background p-0.5"
              role="radiogroup"
            >
              {MERGE_METHODS.map((method) => {
                const selected = draft.pr_merge_method === method;
                return (
                  <button
                    aria-checked={selected}
                    className={cn(
                      "rounded-full px-3 py-1 text-xs font-medium transition",
                      selected ? "bg-accent text-ink" : "text-muted hover:text-ink",
                    )}
                    key={method}
                    onClick={() => setDraft({ ...draft, pr_merge_method: method })}
                    role="radio"
                    type="button"
                  >
                    {t(`gitPanel.mergeMethods.${method}`)}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex items-center justify-between gap-4 py-4">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-ink">{t("gitPanel.forcePushTitle")}</div>
              <p className="mt-0.5 text-xs text-muted">{t("gitPanel.forcePushDetail")}</p>
            </div>
            <SettingsSwitch
              ariaLabel={t("gitPanel.forcePushTitle")}
              checked={draft.always_force_push}
              onChange={(checked) => setDraft({ ...draft, always_force_push: checked })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-4">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-ink">{t("gitPanel.draftPrTitle")}</div>
              <p className="mt-0.5 text-xs text-muted">{t("gitPanel.draftPrDetail")}</p>
            </div>
            <SettingsSwitch
              ariaLabel={t("gitPanel.draftPrTitle")}
              checked={draft.create_draft_prs}
              onChange={(checked) => setDraft({ ...draft, create_draft_prs: checked })}
            />
          </div>

          <GitInstructionField
            detail={t("gitPanel.commitInstructionsDetail")}
            id="git-commit-inst"
            label={t("gitPanel.commitInstructionsTitle")}
            onChange={(value) => setDraft({ ...draft, commit_instructions: value })}
            placeholder={t("gitPanel.commitInstructionsPlaceholder")}
            value={draft.commit_instructions}
          />
          <GitInstructionField
            detail={t("gitPanel.prInstructionsDetail")}
            id="git-pr-inst"
            label={t("gitPanel.prInstructionsTitle")}
            onChange={(value) => setDraft({ ...draft, pr_instructions: value })}
            placeholder={t("gitPanel.prInstructionsPlaceholder")}
            value={draft.pr_instructions}
          />
        </div>

        <div className="pb-4">
          <SettingsConfigSaveFooter
            dirty={isDirty}
            error={mutation.error}
            onSave={() => mutation.mutate(draft)}
            pending={mutation.isPending}
            saveLabel={t("gitPanel.saveChanges")}
            savingLabel={t("gitPanel.saving")}
            unsavedLabel={t("gitPanel.unsavedChanges")}
          >
            <span className="text-xs text-muted">{t("gitPanel.saveHint")}</span>
          </SettingsConfigSaveFooter>
          {isDirty && query.data?.config ? (
            <div className="mt-2 flex justify-end">
              <Button className="h-8 px-3 text-xs" onClick={() => setDraft(query.data.config)} type="button" variant="ghost">
                {t("gitPanel.reset")}
              </Button>
            </div>
          ) : null}
        </div>
      </section>
    </div>
  );
}

function GitHeader() {
  const { t } = useTranslation("settings");
  return (
    <header className="space-y-2">
      <h2 className="text-2xl font-semibold tracking-tight text-ink">{t("gitPanel.title")}</h2>
      <p className="text-sm leading-6 text-muted">{t("gitPanel.detail")}</p>
    </header>
  );
}
