import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { ModelListResponse } from "@talos/sdk-browser";
import { useComputers, useProductScope } from "@/features/computers";
import { AgentProviderSelect, providerDefaultsKey, readProviderDefaults, useAgentProviders, type AgentProviderBrand } from "@/features/agents";
import { useModelsQuery } from "@/features/chat";
import { ComposerModelPicker } from "@/features/chat/components/ComposerModelPicker";
import { ComposerPermissionModeSelect } from "@/features/chat/components/ComposerPermissionModeSelect";
import { modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort } from "@/features/chat/model-selection";
import { createPersistStorage } from "@/shared/store/persist-storage";
import { Button } from "@/shared/ui/Button";

export function SettingsAgentProvidersSection() {
  const { t } = useTranslation("agents");
  const { selected, selectedId } = useComputers();
  const scope = useProductScope();
  const [kind, setKind] = useState<AgentProviderBrand>("kernel");
  const providers = useAgentProviders(selectedId, Boolean(selected?.available));
  const available = providers.data?.data.some(p => p.providerKind === kind && p.available);
  const catalog = useModelsQuery(available ? selectedId : "", undefined, kind === "kernel" ? undefined : kind);
  const storageKey = providerDefaultsKey(scope, selectedId ?? "", kind);
  return <section className="max-w-2xl space-y-5">
    <div className="flex items-center justify-between gap-4">
      <span className="text-sm text-muted">{selected?.displayName}</span>
      <AgentProviderSelect providers={providers.data?.data} value={kind} onChange={setKind} disabled={!selected?.available} />
    </div>
    {catalog.data && available ? <Defaults key={storageKey} storageKey={storageKey} catalog={catalog.data} />
      : <p className="text-sm text-muted">{t(!selected?.available ? "offline" : catalog.isFetching || providers.isLoading ? "loading" : "unavailable")}</p>}
  </section>;
}

function Defaults({ storageKey, catalog }: { storageKey: string; catalog: ModelListResponse }) {
  const { t } = useTranslation(["agents", "chat", "settings"]);
  const [draft, setDraft] = useState(() => readProviderDefaults(storageKey, catalog));
  const [saved, setSaved] = useState(draft);
  const model = draft.model ?? catalog.defaultModelSelection;
  return <>
    <div className="divide-y divide-border rounded-xl border border-border bg-card px-4 text-sm">
      <div className="flex min-h-14 items-center justify-between gap-3">
        {t("agents:model")}
        {catalog.models.length ? <ComposerModelPicker models={modelPickerOptions(catalog.models)}
          selectedModel={modelRefKey(model.modelRef)} reasoningLevel={reasoningLevelForEffort(model.reasoningEffort)}
          onModelChange={key => setDraft({ ...draft, model: modelSelectionForRef(catalog.models, modelRefForKey(key), undefined, model) })}
          onReasoningLevelChange={level => setDraft({ ...draft, model: modelSelectionForRef(catalog.models, model.modelRef, level, model) })} />
          : <span className="text-muted">{t("agents:providerDefault")}</span>}
      </div>
      <div className="flex min-h-14 items-center justify-between gap-3">
        {t("chat:agentAccessMode")}
        <ComposerPermissionModeSelect modes={catalog.permissionModes} defaultMode={catalog.defaultPermissionMode}
          value={draft.permission ?? null} disabled={false}
          onChange={permission => setDraft({ ...draft, permission: permission ?? undefined })} />
      </div>
    </div>
    <p className="text-xs text-muted">{t("settings:providerDefaultsHint")}</p>
    <div className="flex justify-end gap-2">
      <Button variant="secondary" onClick={() => setDraft({})}>{t("agents:useProviderDefault")}</Button>
      <Button disabled={draft === saved} onClick={() => {
        createPersistStorage().setItem(storageKey, JSON.stringify(draft));
        setSaved(draft);
      }}>{t("agents:save")}</Button>
    </div>
  </>;
}
