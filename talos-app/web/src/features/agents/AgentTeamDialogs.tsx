import { useState, type FormEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useProductScope } from "../computers/hooks";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Dialog, DialogContent, DialogTitle } from "@/shared/ui/Dialog";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { generateSessionId } from "../chat/api";
import { defaultAgentAvatar } from "./avatar-options";
import { useAgents, useAgentProviders } from "./queries";
import { AgentProviderSelect } from "./AgentProviderSelect";
import { Select } from "@/shared/ui/Select";

function invalidateTeamQueries(cache: ReturnType<typeof useQueryClient>, scope: string) {
  void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-teams"] });
  void cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] });
  void cache.invalidateQueries({ queryKey: ["talos", scope, "agent"] });
  void cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary"] });
}

export function TeamCreateDialog({ nodeId, onCreated, onClose }: {
  nodeId?: string;
  onCreated: (team: AppProtocol.AgentTeam) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const [name, setName] = useState("");
  const create = useMutation({
    mutationFn: async () => {
      const client = nodeId ? await getTalosClient({ nodeId }) : await getTalosClient({ service: "server" });
      return client.agentTeams.create({ nodeId: nodeId ?? null, name: name.trim() });
    },
    onSuccess: team => {
      invalidateTeamQueries(cache, scope);
      onCreated(team);
    },
  });
  function submit(event: FormEvent) {
    event.preventDefault();
    if (!name.trim()) return;
    create.mutate();
  }
  return <Dialog open onOpenChange={open => { if (!open && !create.isPending) onClose(); }}>
    <DialogContent aria-describedby={undefined} className="max-w-sm">
      <div className="mb-4 flex items-center justify-between">
        <DialogTitle className="text-base font-semibold">{t("newTeam")}</DialogTitle>
        <button aria-label={t("close")} className="agent-control" disabled={create.isPending} onClick={onClose} type="button"><X aria-hidden size={16} /></button>
      </div>
      <form className="space-y-4" onSubmit={submit}>
        <label className="agent-field">{t("teamName")}<Input autoFocus maxLength={80} onChange={event => setName(event.target.value)} value={name} /></label>
        {create.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(create.error, t("teamCreateFailed"))}</p> : null}
        <div className="flex justify-end gap-2">
          <Button disabled={create.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button>
          <Button disabled={create.isPending || !name.trim()} type="submit">{t(create.isPending ? "loading" : "createTeam")}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}

export function AgentTransferDialog({ source, mode, onDone, onClose }: {
  source: AppProtocol.AgentSummary;
  mode: "handoff" | "merge";
  onDone: (target: AppProtocol.AgentRef) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const { agentRef } = source;
  const merge = mode === "merge";
  const members = useAgents(agentRef.nodeId, "", true, undefined, source.teamId);
  const candidates = members.data?.pages.flatMap(page => page.data).filter(member =>
    member.agentRef.agentId !== agentRef.agentId && member.teamId === source.teamId) ?? [];
  const [successorId, setSuccessorId] = useState<string>();
  const [newId] = useState(generateSessionId);
  const [name, setName] = useState("");
  const [provider, setProvider] = useState(source.providerKind);
  const selectedId = successorId ?? candidates[0]?.agentRef.agentId ?? newId;
  const creating = selectedId === newId;
  const providers = useAgentProviders(agentRef.nodeId, creating);
  const successor = candidates.find(member => member.agentRef.agentId === selectedId);
  const ready = creating
    ? name.trim() && providers.data?.data.some(entry => entry.providerKind === provider && entry.available)
    : successor;
  const [preview, setPreview] = useState<{ request: AppProtocol.AgentMergeRequest; result: AppProtocol.AgentMergeResponse }>();
  const transfer = useMutation({
    mutationFn: async () => {
      const client = await getTalosClient({ nodeId: agentRef.nodeId });
      const target = successor ? {
        successorAgentId: successor.agentRef.agentId,
        expectedSuccessorRevision: successor.metadata?.metadataRevision ?? 0,
      } : {
        newSuccessor: {
          agentId: newId, name: name.trim(), enabled: true, description: "",
          providerKind: provider, avatar: defaultAgentAvatar, modelSelection: null,
        },
      };
      const revision = source.metadata?.metadataRevision ?? 0;
      if (!merge) {
        const result = await client.agents.handoff({ agentRef, expectedLeaderRevision: revision, ...target });
        return result.newLeader.agentRef;
      }
      const request = preview ? { ...preview.request, confirm: true } : {
        agentRef, expectedMetadataRevision: revision, ...target, confirm: false,
      };
      const result = await client.agents.merge(request);
      if (!result.committed) {
        setPreview({ request, result });
        return;
      }
      return { nodeId: agentRef.nodeId, agentId: result.targetAgentId };
    },
    onSuccess: target => {
      if (!target) return;
      invalidateTeamQueries(cache, scope);
      if (merge) void cache.invalidateQueries({ queryKey: ["talos", scope, "automation"] });
      onDone(target);
    },
  });
  const blocked = transfer.isPending || (preview ? preview.result.conflicts.length > 0 : !ready);
  function submit(event: FormEvent) {
    event.preventDefault();
    if (!blocked) transfer.mutate();
  }
  function displayName(id: string) {
    if (id === newId) return name.trim();
    if (id === agentRef.agentId) return source.name;
    return candidates.find(member => member.agentRef.agentId === id)?.name ?? id;
  }
  return <Dialog open onOpenChange={open => { if (!open && !transfer.isPending) onClose(); }}>
    <DialogContent aria-describedby={undefined} className="max-h-[90vh] max-w-sm overflow-auto">
      <div className="mb-3 flex items-center justify-between">
        <DialogTitle className="text-base font-semibold">{t(merge ? "mergeAgent" : "handoffLeadership")}</DialogTitle>
        <button aria-label={t("close")} className="agent-control" disabled={transfer.isPending} onClick={onClose} type="button"><X aria-hidden size={16} /></button>
      </div>
      <p className="mb-4 text-xs text-muted">{t(merge ? "mergeDescription" : "handoffDescription", { name: source.name })}</p>
      <form className="space-y-4" onSubmit={submit}>
        {preview ? <div className="space-y-2 break-words text-sm">
          <p>{displayName(preview.result.sourceAgentId)} → {displayName(preview.result.targetAgentId)}</p>
          <p>{t("resultLeader", { name: displayName(preview.result.leaderAgentId) })}</p>
          <p className="text-xs text-muted">{t("mergeSummary", {
            history: preview.result.historySessionIds.length, work: preview.result.workCount, routines: preview.result.routineCount,
          })}</p>
          {preview.result.conflicts.map(conflict => <p key={conflict} className="text-xs text-danger" role="alert">{conflict}</p>)}
        </div> : <fieldset className="space-y-3" disabled={transfer.isPending}>
          <div className="agent-field">
            <label>{t(merge ? "mergeTarget" : "successor")}</label>
            <Select aria-label={t(merge ? "mergeTarget" : "chooseSuccessor")} onValueChange={setSuccessorId}
              options={[...candidates.map(member => ({ value: member.agentRef.agentId, label: member.name })), { value: newId, label: t("newAgent") }]} value={selectedId} />
            {members.hasNextPage ? <Button disabled={members.isFetchingNextPage} onClick={() => void members.fetchNextPage()} type="button" variant="ghost">{t("loadMore")}</Button> : null}
          </div>
          {creating ? <>
            <label className="agent-field">{t("name")}<Input maxLength={256} onChange={event => { setSuccessorId(newId); setName(event.target.value); }} value={name} /></label>
            <div className="agent-field"><label>{t("provider")}</label>
              <AgentProviderSelect value={provider} onChange={setProvider} providers={providers.data?.data} />
            </div>
            {providers.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(providers.error, t("providersFailed"))}</p> : null}
          </> : null}
          {members.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(members.error, t("loadFailed"))}</p> : null}
        </fieldset>}
        {transfer.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(transfer.error, t(merge ? "mergeFailed" : "handoffFailed"))}</p> : null}
        <div className="flex justify-end gap-2">
          <Button disabled={transfer.isPending} onClick={preview ? () => { setPreview(undefined); transfer.reset(); } : onClose} type="button" variant="ghost">{t(preview ? "changeTarget" : "cancel")}</Button>
          <Button disabled={blocked} type="submit">{t(transfer.isPending ? "loading" : !merge ? "handoffConfirm" : preview ? "mergeConfirm" : "previewMerge")}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}

export function MoveTeamDialog({ agent, teams, onDone, onClose }: {
  agent: AppProtocol.AgentSummary;
  teams: AppProtocol.AgentTeam[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const targetOptions = teams.filter(team => team.teamId !== agent.teamId);
  const [targetTeamId, setTargetTeamId] = useState(targetOptions[0]?.teamId ?? "");
  const members = useAgents(agent.agentRef.nodeId, "", agent.role === "leader", undefined, agent.teamId);
  const sameTeamMembers = members.data?.pages.flatMap(page => page.data)
    .filter(entry => entry.agentRef.agentId !== agent.agentRef.agentId && entry.teamId === agent.teamId) ?? [];
  const needsSuccessor = agent.role === "leader" && sameTeamMembers.length > 0;
  const [chosen, setSuccessorId] = useState<string>();
  const successorId = chosen ?? sameTeamMembers[0]?.agentRef.agentId ?? "";
  const successor = sameTeamMembers.find(member => member.agentRef.agentId === successorId);
  const missingMembers = agent.role === "leader" && !members.isSuccess;
  const move = useMutation({
    mutationFn: async () => {
      const client = await getTalosClient({ nodeId: agent.agentRef.nodeId });
      return client.agents.moveTeam({
        agentRef: agent.agentRef,
        expectedMetadataRevision: agent.metadata?.metadataRevision ?? 0,
        targetTeamId,
        successorAgentId: needsSuccessor ? successor?.agentRef.agentId ?? null : null,
        expectedSuccessorRevision: needsSuccessor ? successor?.metadata?.metadataRevision ?? null : null,
      });
    },
    onSuccess: () => {
      invalidateTeamQueries(cache, scope);
      onDone();
    },
  });
  function submit(event: FormEvent) {
    event.preventDefault();
    if (missingMembers || !targetTeamId || (needsSuccessor && !successor)) return;
    move.mutate();
  }
  return <Dialog open onOpenChange={open => { if (!open && !move.isPending) onClose(); }}>
    <DialogContent aria-describedby={undefined} className="max-w-sm">
      <div className="mb-3 flex items-center justify-between">
        <DialogTitle className="text-base font-semibold">{t("moveTeam")}</DialogTitle>
        <button aria-label={t("close")} className="agent-control" disabled={move.isPending} onClick={onClose} type="button"><X aria-hidden size={16} /></button>
      </div>
      <form className="space-y-4" onSubmit={submit}>
        <div className="agent-field">
          <label>{t("targetTeam")}</label>
          <Select aria-label={t("targetTeam")} onValueChange={setTargetTeamId} options={targetOptions.map(team => ({ value: team.teamId, label: team.name }))} value={targetTeamId} />
        </div>
        {needsSuccessor ? <div className="agent-field">
          <label>{t("successor")}</label>
          <p className="text-[11px] text-muted">{t("moveLeaderHint")}</p>
          <Select aria-label={t("chooseSuccessor")} onValueChange={setSuccessorId} options={sameTeamMembers.map(member => ({ value: member.agentRef.agentId, label: member.name }))} value={successorId} />
        </div> : null}
        {members.hasNextPage ? <Button disabled={members.isFetchingNextPage} onClick={() => void members.fetchNextPage()} type="button" variant="ghost">{t("loadMore")}</Button> : null}
        {members.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(members.error, t("loadFailed"))}</p> : null}
        {move.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(move.error, t("moveFailed"))}</p> : null}
        <div className="flex justify-end gap-2">
          <Button disabled={move.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button>
          <Button disabled={missingMembers || move.isPending || !targetTeamId || (needsSuccessor && !successor)} type="submit">{t(move.isPending ? "loading" : "moveConfirm")}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}
