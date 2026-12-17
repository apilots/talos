import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { CustomProviderConfig, LlmConfig, ProviderConfig } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { updateLlmConfig, type LlmConfigResponse } from "@/features/settings/api";
import { llmConfigKey, useLlmConfigQuery, useLlmEnvironmentKey } from "@/features/settings/hooks/useLlmConfigQuery";
import { chatKeys } from "@/features/chat";
import { Panel } from "@/shared/ui/Panel";
import { createUuid } from "@/shared/lib/uuid";
import { CustomProviderMenu } from "./CustomProviderMenu";
import { CustomProviderModal } from "./CustomProviderModal";
import { CUSTOM_PROTOCOLS } from "./providerProtocol";

import { CustomProviderHeader } from "./CustomProviderHeader";
import { SettingsModelDeleteDialog } from "./SettingsModelDeleteDialog";
import { SettingsProviderModels } from "./SettingsProviderModels";
import {
  SettingsConfigPanelMessage,
  SettingsConfigSaveFooter,
  SettingsNativeSelect,
  SettingsProviderTabs,
  useServerConfigEditor,
} from "../provider-config/SettingsProviderConfigPrimitives";

type ProviderKey = Exclude<keyof LlmConfig, "provider" | "model" | "custom_providers">;

const PROVIDER_LABELS = {
  anthropic: "Anthropic",
  openai: "OpenAI",
  bailian: "Bailian",
  deepseek: "DeepSeek",
  ollama: "Ollama",
  openrouter: "OpenRouter",
} satisfies Record<ProviderKey, string>;

function providerConfig(llm: LlmConfig, id: string): ProviderConfig | undefined {
  return Object.hasOwn(PROVIDER_LABELS, id) ? llm[id as ProviderKey] : llm.custom_providers?.[id];
}

function selectedModel(models: ProviderConfig["models"], current: string) {
  return models.some((model) => model.id === current) ? current : models[0]?.id ?? "";
}

const PROVIDERS = Object.entries(PROVIDER_LABELS).map(([key, label]) => ({
  key: key as ProviderKey,
  label,
}));

// ─── Main section ─────────────────────────────────────────────────────────────

export function SettingsLlmConfigEditor({ nodeId }: { nodeId?: string } = {}) {
  const { t } = useTranslation("settings");
  const connectionKey = useLlmEnvironmentKey(nodeId);
  const queryClient = useQueryClient();
  const [activeProvider, setActiveProvider] = useState<string>("anthropic");
  const [providerModal, setProviderModal] = useState<"add" | "edit" | null>(null);
  const [providerToDelete, setProviderToDelete] = useState<{ id: string; name: string } | null>(null);
  const customTriggerRef = useRef<HTMLButtonElement>(null);

  const { data: serverRead, isLoading, error } = useLlmConfigQuery(nodeId);
  const serverConfig = serverRead?.config;
  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor<LlmConfig, LlmConfigResponse>({
    serverConfig,
    queryKey: llmConfigKey(connectionKey),
    mutationFn: (config) => (nodeId ? updateLlmConfig(config, nodeId) : updateLlmConfig(config)),
    onAfterSave: () => {
      void queryClient.invalidateQueries({ queryKey: chatKeys.models(connectionKey) });
    },
  });

  function updateProvider(key: string, patch: Partial<ProviderConfig>) {
    if (!draft) return;
    const { models } = patch;
    const hasDefault = providerConfig(draft, draft.provider)?.models.some((entry) => entry.id === draft.model);
    const provider = models?.length && !hasDefault ? key : draft.provider;
    const model = key === provider && models ? selectedModel(models, draft.model) : draft.model;
    if (Object.hasOwn(PROVIDER_LABELS, key)) {
      setDraft({ ...draft, provider, model, [key]: { ...draft[key as ProviderKey], ...patch } });
    } else {
      const existing = draft.custom_providers?.[key];
      if (existing) setDraft({ ...draft, provider, model, custom_providers: { ...draft.custom_providers, [key]: { ...existing, ...patch } } });
    }
  }

  function setDefaultProvider(key: string) {
    if (!draft) return;
    const models = providerConfig(draft, key)?.models ?? [];
    setDraft({ ...draft, provider: key, model: selectedModel(models, draft.model) });
  }

  function saveCustomProvider(provider: CustomProviderConfig) {
    if (!draft) return;
    const id = providerModal === "edit" ? activeProvider : `custom-${createUuid()}`;
    setDraft({ ...draft, custom_providers: { ...draft.custom_providers, [id]: provider } });
    setActiveProvider(id);
    setProviderModal(null);
  }

  function deleteCustomProvider() {
    if (!draft || !providerToDelete || providerToDelete.id === draft.provider) return;
    const providers = { ...draft.custom_providers };
    delete providers[providerToDelete.id];
    setDraft({ ...draft, custom_providers: providers });
    setActiveProvider("anthropic");
    setProviderToDelete(null);
  }

  function setDefaultModel(modelId: string) {
    if (!draft) return;
    setDraft({ ...draft, model: modelId });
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
        {t("modelsPanel.loading")}
      </SettingsConfigPanelMessage>
    );
  }

  const customProvider = draft.custom_providers?.[activeProvider];
  const selectedConfig = providerConfig(draft, activeProvider);
  const defaultModels = providerConfig(draft, draft.provider)?.models ?? [];
  const providerOptions = [...PROVIDERS, ...Object.entries(draft.custom_providers ?? {}).flatMap(([key, entry]) => entry ? [{ key, label: entry.name }] : [])];
  const activeProviderCapabilities = customProvider ? { default_protocol: customProvider.protocol ?? "chat", protocols: CUSTOM_PROTOCOLS } : serverRead.provider_capabilities[activeProvider];
  if (!activeProviderCapabilities || !selectedConfig) {
    return (
      <SettingsConfigPanelMessage tone="error">
        {t("modelsPanel.providerCapabilitiesMissing", { provider: activeProvider })}
      </SettingsConfigPanelMessage>
    );
  }

  return (
    <Panel className="rounded-[var(--radius-panel)] border-border/80 bg-card/[0.82] p-5">
      {/* Title */}
      <div className="mb-5">
        <div className="text-sm font-medium text-ink">{t("modelsPanel.title")}</div>
        <div className="mt-1 text-sm text-muted">{t("modelsPanel.detail")}</div>
      </div>

      {/* Top controls: Active Provider + Default Model */}
      <div className="mb-5 flex flex-wrap items-center gap-4">
        <div className="flex items-center gap-2">
          <span className="text-sm text-muted">{t("modelsPanel.activeProvider")}</span>
          <SettingsNativeSelect
            onChange={setDefaultProvider}
            options={providerOptions.map(({ key, label }) => ({ value: key, label }))}
            value={draft.provider}
          />
        </div>
        <div className="flex items-center gap-2">
          <span className="text-sm text-muted">{t("modelsPanel.defaultModel")}</span>
          <SettingsNativeSelect
            onChange={setDefaultModel}
            options={defaultModels.length > 0
              ? defaultModels.map((m) => ({ value: m.id, label: m.name || m.id }))
              : [{ value: draft.model, label: draft.model }]}
            value={draft.model}
          />
        </div>
      </div>

      <SettingsProviderTabs
        activeProvider={activeProvider}
        onChange={setActiveProvider}
        providers={PROVIDERS}
        trailing={<CustomProviderMenu providers={draft.custom_providers ?? {}} selected={activeProvider} onSelect={setActiveProvider} onAdd={() => setProviderModal("add")} triggerRef={customTriggerRef} />}
      />

      {customProvider && (
        <CustomProviderHeader
          deleteDisabled={activeProvider === draft.provider}
          name={customProvider.name}
          onDelete={() => setProviderToDelete({ id: activeProvider, name: customProvider.name })}
          onEdit={() => setProviderModal("edit")}
        />
      )}
      {providerToDelete && (
        <SettingsModelDeleteDialog
          fallbackFocusRef={customTriggerRef}
          kind="provider"
          name={providerToDelete.name}
          onClose={() => setProviderToDelete(null)}
          onConfirm={deleteCustomProvider}
        />
      )}
      {providerModal && <CustomProviderModal initial={providerModal === "edit" ? customProvider : undefined} onClose={() => setProviderModal(null)} onSave={saveCustomProvider} />}
      {/* Active provider panel — key resets local modal/edit state on tab switch */}
      <SettingsProviderModels
        key={activeProvider}
        config={selectedConfig}
        custom={Boolean(customProvider)}
        capabilities={activeProviderCapabilities}
        keyConfigured={serverRead?.provider_keys[activeProvider]?.api_key_configured ?? false}
        onChange={(patch) => updateProvider(activeProvider, patch)}
      />

      <SettingsConfigSaveFooter
        dirty={isDirty}
        error={mutation.isError ? mutation.error : null}
        onSave={() => draft && mutation.mutate(draft)}
        pending={mutation.isPending}
        saveLabel={t("modelsPanel.saveChanges")}
        savingLabel={t("modelsPanel.saving")}
        unsavedLabel={t("modelsPanel.unsavedChanges")}
      />
    </Panel>
  );
}
