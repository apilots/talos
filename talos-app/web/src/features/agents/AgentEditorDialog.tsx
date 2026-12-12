import { EditorModeSwitch, MarkdownPreview, useWorkspaceDoc, type EditorMode } from "@/features/workspace-docs";
import { useState, type FormEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { Copy, Pencil, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useComputers, useProductScope } from "../computers/hooks";
import { generateSessionId } from "../chat/api";
import { useModelsQuery } from "../chat";
import { ComposerModelPicker } from "../chat/components/ComposerModelPicker";
import { agentModelSelection, modelPickerOptions, modelRefForKey, modelRefKey, modelSelectionForRef, reasoningLevelForEffort } from "../chat/model-selection";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Dialog, DialogContent, DialogTitle } from "@/shared/ui/Dialog";
import { Button } from "@/shared/ui/Button";
import { Input, Textarea } from "@/shared/ui/Input";
import { Select } from "@/shared/ui/Select";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { AgentAvatar } from "./AgentAvatar";
import { AgentAvatarEditor } from "./AgentAvatarEditor";
import { AgentProviderLogo, agentProviderOptions } from "./AgentProviderLogo";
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
  const [initial] = useState(value);
  const [confirmed, setConfirmed] = useState<AppProtocol.PersonalAgentInfo>();
  const editing = confirmed ?? (duplicate ? undefined : initial);
  const [id] = useState(() => duplicate || !value ? generateSessionId() : value.summary.agentRef.agentId);
  const [nodeId, setNodeId] = useState(value?.summary.agentRef.nodeId ?? initialNodeId ?? computers.localNode?.nodeId ?? "");
  const [name, setName] = useState(value ? duplicate ? t("copyName", { name: value.summary.name }) : value.summary.name : "");
  const identityDoc = useWorkspaceDoc("identity", confirmed?.summary.agentRef ?? value?.summary.agentRef ?? { nodeId, agentId: id }, Boolean(confirmed ?? value));
  const [identity, setIdentity] = useState<string>();
  const [identityMode, setIdentityMode] = useState<EditorMode>("edit");
  const identityContent = identity ?? identityDoc.data?.content ?? "";
  const [avatar, setAvatar] = useState(value?.summary.metadata?.avatar ?? defaultAgentAvatar);
  const [avatarEditor, setAvatarEditor] = useState(false);
  const [provider, setProvider] = useState<AppProtocol.AgentProviderKind>(value?.definition.providerKind ?? "kernel");
  const bindingFixed = Boolean(editing);
  const selectedComputer = computers.nodes.find(computer => computer.nodeId === nodeId);
  const available = selectedComputer?.available ?? false;
  const providers = useAgentProviders(nodeId || undefined, available);
  const providerAvailable = available && providers.isSuccess && providers.data.data.some(item => item.providerKind === provider && item.available);
  const kernel = provider === "kernel";
  const catalog = useModelsQuery(available && (kernel || (bindingFixed && providerAvailable)) ? nodeId : "", editing?.summary.agentRef.agentId);
  const [draftSelection, setDraftSelection] = useState(duplicate && !kernel ? undefined : value?.summary.metadata?.modelSelection ?? undefined);
  const nativeSelection = editing ? agentModelSelection(catalog.data, draftSelection) : undefined;
  const selection = draftSelection ?? catalog.data?.defaultModelSelection;
  const model = kernel ? selection?.modelRef : undefined;
  const effort = reasoningLevelForEffort(selection?.reasoningEffort ?? null);
  const save = useMutation({
    mutationFn: async () => {
      const client = await getTalosClient({ service: "server" });
      const api = client.agents;
      const modelSelection = kernel
        ? modelSelectionForRef(catalog.data?.models, model, effort)
        : draftSelection;
      const fields = { agentRef: { nodeId, agentId: id }, name: name.trim(), enabled: initial?.definition.enabled ?? true, description: initial?.definition.description ?? "", avatar, modelSelection: modelSelection ?? null };
      const saved = editing
        ? api.update({ ...fields, expectedDefinitionRevision: editing.definition.definitionRevision, expectedMetadataRevision: editing.summary.metadata?.metadataRevision ?? null })
        : api.create({ ...fields, providerKind: provider });
      const agent = await saved;
      setIdentity(identityContent);
      setConfirmed(agent);
      if (!editing || identityContent !== identityDoc.data?.content) {
        await client.workspaceDocs.put("identity", {
          content: identityContent,
          base_version: editing && identityDoc.data?.version_token
            ? { mode: "match", version_token: identityDoc.data.version_token }
            : { mode: "must_not_exist" },
        }, { nodeId, agentId: id });
      }
      return agent;
    },
    onSettled: () => {
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] });
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agent"] });
      void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary"] });
      void cache.invalidateQueries({ predicate: query => query.queryKey[2] === "workspace-doc" });
    },
    onSuccess: onSaved,
  });
  const error = save.error ?? identityDoc.error ?? (!bindingFixed ? providers.error : null);
  function submit(event: FormEvent) { event.preventDefault(); save.mutate(); }
  return <Dialog open onOpenChange={open => { if (!open && !save.isPending) onClose(); }}><DialogContent aria-describedby={undefined} className="agent-editor-dialog max-w-[520px] max-h-[calc(100dvh-3rem)] overflow-y-auto" onCloseAutoFocus={restoreFocus}>
    <div className="flex items-center justify-between"><DialogTitle className="text-[23px] font-semibold leading-tight">{t(bindingFixed ? "edit" : "newAgent")}</DialogTitle><button aria-label={t("close")} className="agent-control" disabled={save.isPending} onClick={onClose} type="button"><X aria-hidden size={17} /></button></div>
    <form onSubmit={submit}>
      <div className="agent-profile-avatar"><button aria-label={t("chooseAvatar")} onClick={() => setAvatarEditor(true)} type="button"><AgentAvatar avatar={avatar} className="!size-14 sm:!size-[70px]" nodeId={nodeId || undefined} /><span className="agent-avatar-edit"><Pencil aria-hidden size={12} /></span></button></div>
      <label className="agent-field">{t("name")}<Input autoFocus maxLength={256} onChange={event => setName(event.target.value)} value={name} /></label>
      <div className="agent-field"><div className="flex items-center justify-between gap-3"><label htmlFor="agent-identity">{t("identity")}</label><EditorModeSwitch mode={identityMode} setMode={setIdentityMode} /></div>{identityMode === "edit" ? <Textarea id="agent-identity" className="min-h-[94px] max-h-40 sm:max-h-56 resize-y" onChange={event => setIdentity(event.target.value)} placeholder={t("instructionsPlaceholder")} value={identityContent} /> : <MarkdownPreview className="mt-0 min-h-[94px] max-h-40 sm:max-h-56 overflow-y-auto rounded-[10px] p-3 font-normal" emptyText={t("workspaceDocs:emptyPreview")} text={identityContent} />}</div>
      <div className="agents-form-grid">
        <div className="agent-field"><label id="agent-computer-label">{t("computer")}</label><Select aria-label={t("computer")} disabled={bindingFixed} onValueChange={next => { setNodeId(next); setDraftSelection(undefined); }} options={computers.nodes.map(computer => ({ value: computer.nodeId, label: computer.displayName }))} value={nodeId} /></div>
        <div className="agent-field"><label>{t("provider")}</label><Select aria-label={t("provider")} disabled={bindingFixed} onValueChange={value => { setProvider(value as AppProtocol.AgentProviderKind); setDraftSelection(undefined); }} options={agentProviderOptions.map(item => ({ value: item.kind, label: item.name, icon: <AgentProviderLogo provider={item.kind} />, disabled: !available || !providers.isSuccess || !providers.data.data.some(provider => provider.providerKind === item.kind && provider.available) }))} value={provider} /></div>
      </div>
      <div className="agent-model-field"><span>{t("model")}</span>
        <ComposerModelPicker models={modelPickerOptions(catalog.data?.models)} selectedModel={model ? modelRefKey(model) : undefined}
          reasoningLevel={effort} disabled={!providerAvailable || (!kernel && !nativeSelection)}
          agentControls={kernel ? undefined : { options: catalog.data?.agentOptions ?? [], selection: nativeSelection, defaultSelection: catalog.data?.defaultModelSelection, onChange: setDraftSelection }}
          onModelChange={key => setDraftSelection(modelSelectionForRef(catalog.data?.models, modelRefForKey(key)))}
          onReasoningLevelChange={level => setDraftSelection(modelSelectionForRef(catalog.data?.models, model, level))} />
      </div>
      {nodeId && !available ? <p className="text-xs text-muted">{t("offline")}</p> : null}
      {error ? <p className="mt-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(error, t("saveFailed"))}</p> : null}
      <div className="agent-form-footer"><div className="flex gap-2">{onCopy ? <Button disabled={save.isPending} onClick={onCopy} type="button" variant="ghost"><Copy aria-hidden size={14} />{t("copy")}</Button> : null}{onDelete ? <Button className="text-danger" disabled={save.isPending} onClick={onDelete} type="button" variant="ghost">{t("delete")}</Button> : null}</div><div className="flex gap-2"><Button disabled={save.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button><Button disabled={save.isPending || !nodeId || !name.trim() || !available || (!bindingFixed && !providerAvailable) || Boolean((confirmed ?? value) && !identityDoc.data)} type="submit">{t(save.isPending ? "loading" : bindingFixed ? "save" : "create")}</Button></div></div>
    </form>
    {avatarEditor ? <AgentAvatarEditor nodeId={nodeId || undefined} onClose={() => setAvatarEditor(false)} onSave={next => { setAvatar(next); setAvatarEditor(false); }} value={avatar} /> : null}
  </DialogContent></Dialog>;
}
