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

export function LeaderHandoffDialog({ leader, members, onDone, onClose }: {
  leader: AppProtocol.AgentSummary;
  members: AppProtocol.AgentSummary[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const [successorId, setSuccessorId] = useState(members[0]?.agentRef.agentId ?? "");
  const successor = members.find(member => member.agentRef.agentId === successorId);
  const handoff = useMutation({
    mutationFn: async () => {
      if (!successor) throw new Error("Missing successor");
      const client = await getTalosClient({ nodeId: leader.agentRef.nodeId });
      return client.agents.handoff({
        agentRef: leader.agentRef,
        expectedLeaderRevision: leader.metadata?.metadataRevision ?? 0,
        successorAgentId: successor.agentRef.agentId,
        expectedSuccessorRevision: successor.metadata?.metadataRevision ?? 0,
      });
    },
    onSuccess: () => {
      invalidateTeamQueries(cache, scope);
      onDone();
    },
  });
  function submit(event: FormEvent) {
    event.preventDefault();
    if (!successor) return;
    handoff.mutate();
  }
  return <Dialog open onOpenChange={open => { if (!open && !handoff.isPending) onClose(); }}>
    <DialogContent aria-describedby={undefined} className="max-w-sm">
      <div className="mb-3 flex items-center justify-between">
        <DialogTitle className="text-base font-semibold">{t("handoffLeadership")}</DialogTitle>
        <button aria-label={t("close")} className="agent-control" disabled={handoff.isPending} onClick={onClose} type="button"><X aria-hidden size={16} /></button>
      </div>
      <p className="mb-4 text-xs text-muted">{t("handoffDescription")}</p>
      {members.length === 0 ? <p className="mb-4 text-xs text-muted">{t("noOtherMembers")}</p> : (
        <form className="space-y-4" onSubmit={submit}>
          <div className="agent-field">
            <label>{t("successor")}</label>
            <Select aria-label={t("chooseSuccessor")} onValueChange={setSuccessorId} options={members.map(member => ({ value: member.agentRef.agentId, label: member.name }))} value={successorId} />
          </div>
          {handoff.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(handoff.error, t("handoffFailed"))}</p> : null}
          <div className="flex justify-end gap-2">
            <Button disabled={handoff.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button>
            <Button disabled={handoff.isPending || !successor} type="submit">{t(handoff.isPending ? "loading" : "handoffConfirm")}</Button>
          </div>
        </form>
      )}
    </DialogContent>
  </Dialog>;
}

export function MoveTeamDialog({ agent, teams, sameTeamMembers, onDone, onClose }: {
  agent: AppProtocol.AgentSummary;
  teams: AppProtocol.AgentTeam[];
  sameTeamMembers: AppProtocol.AgentSummary[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const cache = useQueryClient();
  const targetOptions = teams.filter(team => team.teamId !== agent.teamId);
  const [targetTeamId, setTargetTeamId] = useState(targetOptions[0]?.teamId ?? "");
  const needsSuccessor = agent.role === "leader" && sameTeamMembers.length > 0;
  const [successorId, setSuccessorId] = useState(sameTeamMembers[0]?.agentRef.agentId ?? "");
  const successor = sameTeamMembers.find(member => member.agentRef.agentId === successorId);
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
    if (!targetTeamId || (needsSuccessor && !successor)) return;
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
        {move.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(move.error, t("moveFailed"))}</p> : null}
        <div className="flex justify-end gap-2">
          <Button disabled={move.isPending} onClick={onClose} type="button" variant="ghost">{t("cancel")}</Button>
          <Button disabled={move.isPending || !targetTeamId || (needsSuccessor && !successor)} type="submit">{t(move.isPending ? "loading" : "moveConfirm")}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}
