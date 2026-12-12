import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useState } from "react";
import type {
  WebSearchProviderRuntimeConfig,
  WebSearchToolConfig,
} from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import {
  updateWebSearchConfig,
  type WebSearchConfigResponse,
} from "@/features/settings/api";
import {
  useWebSearchConfigQuery,
  webSearchConfigKey,
} from "@/features/settings/hooks/useWebSearchConfigQuery";
import { useEnvironmentKey } from "@/features/computers";
import { Input } from "@/shared/ui/Input";
import { Panel } from "@/shared/ui/Panel";
import {
  SettingsConfigPanelMessage,
  SettingsConfigSaveFooter,
  SettingsNativeSelect,
  SettingsProviderFieldRow,
  SettingsProviderKeyField,
  SettingsProviderTabs,
  useServerConfigEditor,
} from "../provider-config/SettingsProviderConfigPrimitives";

type WebSearchProviderKey = "firecrawl" | "brave" | "tavily";

const PROVIDERS: Array<{ key: WebSearchProviderKey; label: string }> = [
  { key: "firecrawl", label: "Firecrawl" },
  { key: "brave", label: "Brave" },
  { key: "tavily", label: "Tavily" },
];

function configured(provider: WebSearchProviderRuntimeConfig | undefined): boolean {
  return provider?.api_key === "********";
}

export function SettingsWebSearchConfigEditor() {
  const { t } = useTranslation("settings");
  const connectionKey = useEnvironmentKey();
  const [activeProvider, setActiveProvider] = useState<WebSearchProviderKey>("firecrawl");
  const { data: serverRead, isLoading, error } = useWebSearchConfigQuery();
  const serverConfig = serverRead?.config;
  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor<
    WebSearchToolConfig,
    WebSearchConfigResponse
  >({
    serverConfig,
    queryKey: webSearchConfigKey(connectionKey),
    mutationFn: updateWebSearchConfig,
  });

  function updateProvider(
    key: WebSearchProviderKey,
    patch: Partial<WebSearchProviderRuntimeConfig>,
  ) {
    if (!draft) return;
    setDraft({ ...draft, [key]: { ...draft[key], ...patch } });
  }

  if (error) {
    return (
      <SettingsConfigPanelMessage tone="error">
        {userVisibleErrorMessage(error, "Request failed.")}
      </SettingsConfigPanelMessage>
    );
  }

  if (isLoading || !draft || !serverRead) {
    return (
      <SettingsConfigPanelMessage tone="muted">
        {t("webSearchPanel.loading")}
      </SettingsConfigPanelMessage>
    );
  }

  const providerConfig = draft[activeProvider];
  const serverProviderConfig = serverConfig?.[activeProvider];

  return (
    <Panel className="rounded-[var(--radius-panel)] border-border/80 bg-card/[0.82] p-5">
      <div className="mb-5">
        <div className="text-sm font-medium text-ink">{t("webSearchPanel.title")}</div>
        <div className="mt-1 text-sm text-muted">{t("webSearchPanel.detail")}</div>
      </div>

      <div className="mb-5 flex flex-wrap items-center gap-4">
        <div className="flex items-center gap-2">
          <span className="text-sm text-muted">{t("webSearchPanel.activeProvider")}</span>
          <SettingsNativeSelect
            onChange={(provider) => setDraft({ ...draft, provider })}
            options={PROVIDERS.map(({ key, label }) => ({ value: key, label }))}
            value={draft.provider}
          />
        </div>
      </div>

      <SettingsProviderTabs
        activeProvider={activeProvider}
        onChange={setActiveProvider}
        providers={PROVIDERS}
      />

      <div className="space-y-3">
        <SettingsProviderKeyField
          clearLabel={t("webSearchPanel.clearApiKey")}
          configured={configured(providerConfig) || configured(serverProviderConfig)}
          label={t("webSearchPanel.apiKey")}
          onChange={(value) => updateProvider(activeProvider, { api_key: value })}
          onClear={() => updateProvider(activeProvider, { api_key: "" })}
          value={providerConfig.api_key ?? ""}
        />

        <SettingsProviderFieldRow label={t("webSearchPanel.baseUrl")}>
          <Input
            aria-label={t("webSearchPanel.baseUrl")}
            className="flex-1 text-sm font-mono"
            onChange={(event) =>
              updateProvider(activeProvider, { base_url: event.target.value || undefined })}
            placeholder="https://api.example.com"
            value={providerConfig.base_url ?? ""}
          />
        </SettingsProviderFieldRow>

        <SettingsProviderFieldRow label={t("webSearchPanel.timeout")}>
          <Input
            aria-label={t("webSearchPanel.timeout")}
            className="w-40 text-sm font-mono"
            min={1}
            onChange={(event) => {
              const timeout = Number(event.target.value);
              updateProvider(activeProvider, {
                timeout_ms: Number.isFinite(timeout) && timeout > 0 ? timeout : 1,
              });
            }}
            type="number"
            value={providerConfig.timeout_ms}
          />
          <span className="text-sm text-muted">{t("webSearchPanel.milliseconds")}</span>
        </SettingsProviderFieldRow>
      </div>

      <SettingsConfigSaveFooter
        dirty={isDirty}
        error={mutation.isError ? mutation.error : null}
        onSave={() => draft && mutation.mutate(draft)}
        pending={mutation.isPending}
        saveLabel={t("webSearchPanel.saveChanges")}
        savingLabel={t("webSearchPanel.saving")}
        unsavedLabel={t("webSearchPanel.unsavedChanges")}
      >
        <span className="text-sm text-muted">{t("webSearchPanel.nextTurn")}</span>
      </SettingsConfigSaveFooter>
    </Panel>
  );
}
