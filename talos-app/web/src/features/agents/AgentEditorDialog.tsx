import { useEffect, useState, type FormEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { TalosApiError, type AppProtocol } from "@talos/sdk-core";
import { Copy, Pencil, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useComputers, useProductScope } from "../computers/hooks";
import { generateSessionId } from "../chat/api";
import { useModelsQuery } from "../chat";
import { ComposerModelPicker } from "../chat/components/ComposerModelPicker";
import { modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort, reasoningLevelForModel } from "../chat/model-selection";
import type { ReasoningLevel } from "@/shared/types/ui";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Dialog, DialogContent, DialogTitle } from "@/shared/ui/Dialog";
import { Button } from "@/shared/ui/Button";
import { Input, Textarea } from "@/shared/ui/Input";
import { Select } from "@/shared/ui/Select";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { AgentAvatar } from "./AgentAvatar";
import { AgentAvatarEditor } from "./AgentAvatarEditor";
import { AgentProviderLogo, agentProviderName } from "./AgentProviderLogo";
import { defaultAgentAvatar } from "./avatar-options";
import { useAgentProviders } from "./queries";

export function AgentEditorDialog({ value, duplicate = false, initialNodeId, onSaved, onClose, onCopy, onDelete }: {
  value?: AppProtocol.PersonalAgentInfo;
  duplicate?: boolean;
  initialNodeId?: string;
  onSaved: (agent: AppProtocol.PersonalAgentInfo) => void;
  onClose: () => void;
  onCopy?: () => void;
  onDelete?: () => void;
}) {
  const { t } = useTranslation("agents");
  const restoreFocus = useDialogFocusReturn();
  const computers = useComputers();
  const scope = useProductScope();
  const cache = useQueryClient();
  const [saved, setSaved] = useState(duplicate ? undefined : value);
  const [id] = useState(() => duplicate || !value ? generateSessionId() : value.summary.agentRef.agentId);
  const [nodeId, setNodeId] = useState(value?.summary.agentRef.nodeId ?? initialNodeId ?? computers.localNode?.nodeId ?? "");
  const [name, setName] = useState(value ? duplicate ? t("copyName", { name: value.summary.name }) : value.summary.name : "");
  const [instructions, setInstructions] = useState(value?.definition.instructions ?? "");
  const [avatar, setAvatar] = useState(value?.summary.metadata?.avatar ?? defaultAgentAvatar);
  const [avatarEditor, setAvatarEditor] = useState(false);
  const [provider, setProvider] = useState<AppProtocol.AgentProviderKind>(value?.definition.providerKind ?? "kernel");
  const catalog = useModelsQuery(nodeId || undefined);
  const [model, setModel] = useState(value?.summary.metadata?.modelSelection?.modelRef);
  const [effort, setEffort] = useState<ReasoningLevel>(reasoningLevelForEffort(value?.summary.metadata?.modelSelection?.reasoningEffort ?? null));
  useEffect(() => { if (!model && catalog.data?.defaultModelSelection) { setModel(catalog.data.defaultModelSelection.modelRef); setEffort(reasoningLevelForEffort(catalog.data.defaultModelSelection.reasoningEffort)); } }, [catalog.data, model]);
  const providers = useAgentProviders(nodeId || undefined);
  const bindingFixed = Boolean(saved);
  const selectedComputer = computers.nodes.find(computer => computer.nodeId === nodeId);
  const available = selectedComputer?.available ?? false;
  const save = useMutation({
    mutationFn: async () => {
      const api = (await getTalosClient({ service: "server" })).agents;
      const fields = { agentRef: { nodeId, agentId: id }, name: name.trim(), enabled: saved?.definition.enabled ?? value?.definition.enabled ?? true, description: saved?.definition.description ?? value?.definition.description ?? "", instructions, avatar, modelSelection: modelSelectionForRef(catalog.data?.models, model, effort) ?? null };
      const result = saved
        ? await api.update({ ...fields, expectedDefinitionRevision: saved.definition.definitionRevision, expectedMetadataRevision: saved.summary.metadata?.metadataRevision ?? null })
        : await api.create({ ...fields, providerKind: provider });
      setSaved(result.agent);
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] });
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agent"] });
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary"] });
      if (result.error) throw new TalosApiError(result.error);
      return result.agent;
    },
    onSuccess: onSaved,
  });
  function submit(event: FormEvent) { event.preventDefault(); save.mutate(); }
  return <Dialog open onOpenChange={open => { if (!open && !save.isPending) onClose(); }}><DialogContent aria-describedby={undefined} className="agent-editor-dialog max-w-[520px]" onCloseAutoFocus={restoreFocus}>
    <div className="flex items-center justify-between"><DialogTitle className="text-[23px] font-semibold leading-tight">{t(bindingFixed ? "edit" : "newAgent")}</DialogTitle><button aria-label={t("close")} className="agent-control" disabled={save.isPending} onClick={onClose} type="button"><X aria-hidden size={17} /></button></div>
    <form onSubmit={submit}>
      <div className="agent-profile-avatar"><button aria-label={t("chooseAvatar")} onClick={() => setAvatarEditor(true)} type="button"><AgentAvatar avatar={avatar} className="!size-[70px]" nodeId={nodeId || undefined} /><span className="agent-avatar-edit"><Pencil aria-hidden size={12} /></span></button></div>
      <label className="agent-field">{t("name")}<Input autoFocus maxLength={256} onChange={event => setName(event.target.value)} value={name} /></label>
      <label className="agent-field">{t("instructions")}<Textarea className="min-h-[94px] resize-y" onChange={event => setInstructions(event.target.value)} placeholder={t("instructionsPlaceholder")} value={instructions} /></label>
      <div className="agents-form-grid">
        <div className="agent-field"><label id="agent-computer-label">{t("computer")}</label><Select aria-label={t("computer")} disabled={bindingFixed} onValueChange={next => { setNodeId(next); setModel(undefined); }} options={computers.nodes.map(computer => ({ value: computer.nodeId, label: computer.displayName }))} value={nodeId} /></div>
        <div className="agent-field"><label>{t("provider")}</label><Select aria-label={t("provider")} disabled={bindingFixed} onValueChange={value => setProvider(value as AppProtocol.AgentProviderKind)} options={[{ value: "kernel", label: agentProviderName("kernel"), icon: <AgentProviderLogo provider="kernel" /> }, { value: "codex", label: "Codex", icon: <AgentProviderLogo provider="codex" />, disabled: true }, { value: "antigravity", label: "Antigravity", icon: <AgentProviderLogo provider="antigravity" />, disabled: true }, { value: "pi", label: "Pi", icon: <AgentProviderLogo provider="pi" />, disabled: true }]} value={provider} /></div>
      </div>
      <div className="agent-model-field"><span>{t("model")}</span><ComposerModelPicker models={modelPickerOptions(catalog.data?.models)} selectedModel={model ? modelRefKey(model) : undefined} reasoningLevel={effort} onModelChange={key => { const ref = modelRefForKey(key); setModel(ref); setEffort(reasoningLevelForModel(catalog.data?.models, ref)); }} onReasoningLevelChange={setEffort} disabled={!available} /></div>
      {nodeId && !available ? <p className="text-xs text-muted">{t("offline")}</p> : null}
      {providers.error || save.error ? <p className="mt-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(save.error ?? providers.error, t("saveFailed"))}</p> : null}
      <div className="agent-form-footer"><div className="flex gap-2">{onCopy ? <Button disabled={save.isPending} onClick={onCopy} type="button" variant="ghost"><Copy aria-hidden size={14} />{t("copy")}</Button> : null}{onDelete ? <Button className="text-danger" disabled={save.isPending} onClick={onDelete} type="button" variant="ghost">{t("delete")}</Button> : null}</div><div className="flex gap-2"><Button disabled={save.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button><Button disabled={save.isPending || !nodeId || !name.trim() || !available || (!bindingFixed && !providers.data?.data.some(item => item.kind === provider && item.available))} type="submit">{t(save.isPending ? "loading" : bindingFixed ? "save" : "create")}</Button></div></div>
    </form>
    {avatarEditor ? <AgentAvatarEditor nodeId={nodeId || undefined} onClose={() => setAvatarEditor(false)} onSave={next => { setAvatar(next); setAvatarEditor(false); }} value={avatar} /> : null}
  </DialogContent></Dialog>;
}
