import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Monitor, RefreshCw, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AgentProviderDefaults, ModelListResponse } from "@talos/sdk-browser";
import { useComputers } from "@/features/computers";
import { AgentProviderSelect, useAgentProviders, type AgentProviderBrand } from "@/features/agents";
import { chatKeys, useModelsQuery } from "@/features/chat";
import { listModels } from "@/features/chat/api";
import { ComposerModelPicker } from "@/features/chat/components/ComposerModelPicker";
import { ComposerPermissionModeSelect } from "@/features/chat/components/ComposerPermissionModeSelect";
import { hasPermissionChoice, modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort } from "@/features/chat/model-selection";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { getAgentProvidersConfig, updateAgentProviderDefaults, type AgentProvidersConfigResponse } from "../api";
import { AgentProviderDetailsPanel } from "./AgentProviderDetailsPanel";
import { useServerConfigEditor } from "./provider-config/SettingsProviderConfigPrimitives";

export function SettingsAgentProvidersSection() {
  const { t } = useTranslation("agents");
  const cache = useQueryClient();
  const { selected, selectedId, scope } = useComputers();
  const [kind, setKind] = useState<AgentProviderBrand>("kernel");
  const providers = useAgentProviders(selectedId, Boolean(selected?.available));
  const provider = providers.data?.data.find(p => p.providerKind === kind);
  const available = selected?.available && provider?.available;
  const cli = { kernel: "Talos", codex: "codex", claude: "claude", antigravity: "agy", pi: "pi" }[kind];
  const providerKind = kind === "kernel" ? undefined : kind;
  const catalog = useModelsQuery(available ? selectedId : "", undefined, providerKind);
  const queryKey = ["talos", scope, "agent-providers-config", selectedId];
  const config = useQuery({
    queryKey,
    queryFn: () => getAgentProvidersConfig(selectedId),
    enabled: Boolean(selectedId && selected?.available),
  });
  const refreshMutation = useMutation({
    mutationFn: (target: { nodeId: string; scope: string; providerKind: typeof providerKind }) =>
      listModels(target.nodeId, undefined, target.providerKind, true),
    onSuccess: (data, target) => {
      const modelsRoot = chatKeys.models(JSON.stringify([target.scope, target.nodeId]));
      cache.setQueryData(
        [...modelsRoot, { agentId: undefined, providerKind: target.providerKind }],
        data,
      );
      void cache.invalidateQueries({ queryKey: modelsRoot });
    },
  });
  const error = refreshMutation.error ?? config.error ?? providers.error ?? (available ? catalog.error : null);
  const reason = provider?.unavailableReason ?? "unknown";
  const refreshedTime = catalog.data?.refreshedAt
    ? new Date(Number(catalog.data.refreshedAt)).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : null;
  return <section className="max-w-2xl space-y-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <span className="flex min-w-0 items-center gap-2 text-sm text-muted">
        <Monitor aria-hidden className="size-4 shrink-0" />
        <span className="truncate" title={selected?.displayName}>{t("settings:providerDefaultsScope", { computer: selected?.displayName })}</span>
      </span>
      <div className="flex items-center gap-2">
        <div className="w-48 max-w-full">
          <AgentProviderSelect allowUnavailable value={kind} onChange={next => { refreshMutation.reset(); setKind(next); }} disabled={!selected?.available} />
        </div>
        {available && (
          <Button
            variant="ghost"
            disabled={refreshMutation.isPending}
            onClick={() => refreshMutation.mutate({ nodeId: selectedId, scope, providerKind })}
            title={refreshedTime ? t("lastRefreshed", { time: refreshedTime }) : undefined}
          >
            <RefreshCw aria-hidden className={`size-4 ${refreshMutation.isPending ? "animate-spin" : ""}`} />
            <span>{t(refreshMutation.isPending ? "refreshingProvider" : "refreshProvider")}</span>
          </Button>
        )}
      </div>
    </div>
    {refreshedTime && available && (
      <p className="text-xs text-muted">{t("lastRefreshed", { time: refreshedTime })}</p>
    )}
    {selected?.available && error && <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(error, t("providersFailed"))}</p>}
    {!selected?.available ? <p className="text-sm text-muted">{t("offline")}</p>
      : providers.error ? null
      : !providers.data ? <p className="text-sm text-muted">{t(providers.isFetching ? "loading" : "unavailable")}</p>
      : !available && reason === "missingCli" ? <p role="status" className="flex items-start gap-2 text-sm text-warning">
        <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0" />
        {t("providerWarning.missingCli", { cli })}
      </p>
      : !available ? <p role="status" className="text-sm text-muted">{t(`providerWarning.${reason}`, { cli })}</p>
      : !error && (!catalog.data || !config.data) ? <p className="text-sm text-muted">{t(catalog.isFetching || config.isLoading ? "loading" : "unavailable")}</p>
      : null}
    {selectedId && selected?.available && config.data && !config.error && (available || config.data.config[kind]) &&
      <Defaults key={JSON.stringify([queryKey, kind, config.data.config])} scope={scope} queryKey={queryKey}
        nodeId={selectedId} kind={kind} config={config.data.config} catalog={available && !catalog.error ? catalog.data : undefined} />}
    {available && catalog.data && !catalog.error && kind !== "kernel" && (
      <AgentProviderDetailsPanel
        accounts={catalog.data.accounts}
        models={catalog.data.models}
      />
    )}
  </section>;
}

function Defaults({ nodeId, kind, scope, queryKey, config, catalog }: {
  nodeId: string; kind: AgentProviderBrand; scope: string; queryKey: string[];
  config: AgentProvidersConfigResponse["config"]; catalog?: ModelListResponse;
}) {
  const { t } = useTranslation(["agents", "chat", "settings"]);
  const cache = useQueryClient();
  const { draft, setDraft, mutation, isDirty } = useServerConfigEditor({
    serverConfig: config,
    queryKey,
    mutationFn: next => updateAgentProviderDefaults(nodeId, kind, next[kind] ?? null),
    onAfterSave: () => { void cache.invalidateQueries({ queryKey: chatKeys.models(JSON.stringify([scope, nodeId])) }); },
  });
  if (!draft || (!catalog && !config[kind])) return null;
  const saved = config[kind];
  const editable = catalog && (catalog.models.length > 0 || hasPermissionChoice(catalog.permissionModes, catalog.defaultPermissionMode));
  const defaults = draft[kind] ?? {};
  const inherited = saved?.model ? undefined : catalog?.defaultModelSelection;
  const model = defaults.model ?? inherited?.modelRef;
  const effort = defaults.model ? defaults.reasoningEffort : inherited?.reasoningEffort;
  function change(next: AgentProviderDefaults) {
    setDraft({ ...draft, [kind]: Object.values(next).some(Boolean) ? next : undefined });
  }
  function changeModel(selection: ReturnType<typeof modelSelectionForRef>) {
    if (selection) change({ ...defaults, model: selection.modelRef, reasoningEffort: selection.reasoningEffort ?? undefined });
  }
  function save() {
    if (!draft) return;
    // The catalog exposes the effective mode, so removing an override can reveal an unknown default.
    if (saved?.permissionMode && !defaults.permissionMode && (catalog?.permissionModes?.includes("fullAccess") ?? true)
      && !window.confirm(t("settings:providerResetConfirmation"))) return;
    mutation.mutate(draft);
  }
  return <>
    {catalog && <div className="divide-y divide-border rounded-xl border border-border bg-card px-4 text-sm">
      <div className="flex min-h-14 flex-wrap items-center justify-between gap-x-3 gap-y-1 py-2">
        {t("agents:model")}
        {catalog.models.length ? <ComposerModelPicker models={modelPickerOptions(catalog.models)} disabled={mutation.isPending}
          selectedModel={model && modelRefKey(model)}
          reasoningLevel={reasoningLevelForEffort(effort ?? null)}
          onModelChange={key => changeModel(modelSelectionForRef(catalog.models, modelRefForKey(key)))}
          onReasoningLevelChange={level => changeModel(modelSelectionForRef(catalog.models, model, level))} />
          : <span className="text-muted">{t("agents:providerDefault")}</span>}
      </div>
      <div className="flex min-h-14 flex-wrap items-center justify-between gap-x-3 gap-y-1 py-2">
        {t("chat:agentAccessMode")}
        <ComposerPermissionModeSelect providerDefault modes={catalog.permissionModes}
          defaultMode={saved?.permissionMode ? undefined : catalog.defaultPermissionMode}
          value={defaults.permissionMode ?? null} disabled={mutation.isPending}
          onChange={permission => change({ ...defaults, permissionMode: permission ?? undefined })} />
      </div>
    </div>}
    {mutation.error && <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(mutation.error, t("settings:requestFailed"))}</p>}
    {(editable || saved) && <div className="flex flex-wrap justify-end gap-2">
      {draft[kind] && <Button variant="ghost" disabled={mutation.isPending} onClick={() => change({})}>{t("agents:useProviderDefault")}</Button>}
      <Button disabled={!isDirty || mutation.isPending} onClick={save}>{t(mutation.isPending ? "settings:modelsPanel.saving" : "agents:save")}</Button>
    </div>}
  </>;
}
