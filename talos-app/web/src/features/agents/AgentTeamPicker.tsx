import type { AppProtocol } from "@talos/sdk-core";
import { ChevronRight, Plus, Users } from "lucide-react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { avatarStatus, useAgentActivityStatus } from "./agent-status";
import { AgentAvatar } from "./AgentAvatar";
import { defaultAgentAvatar } from "./avatar-options";
import { teamMembers, useAgents, useAgentTeams } from "./queries";

export function AgentTeamPicker({ computer, onSelect, onCreate }: {
  computer: AppProtocol.NodeInfo;
  onSelect: (team: AppProtocol.AgentTeam) => void;
  onCreate: (nodeId: string) => void;
}) {
  const { t } = useTranslation("agents");
  const { nodeId, available, displayName } = computer;
  const teams = useAgentTeams(nodeId, available);
  const entries = teams.data?.data.filter(team => team.nodeId === nodeId);
  const { data, error, hasNextPage } = useAgents(nodeId, "", Boolean(available && entries?.length));
  // Preview only complete first pages. Never fan out into per-Team or extra page requests.
  return <section aria-label={displayName} className="mb-5">
    <h2 className="mb-1 truncate px-2 text-xs text-muted">{displayName}</h2>
    {!available ? <p className="px-2 py-3 text-xs text-muted">{t("offline")}</p>
      : teams.error ? <p role="alert" className="px-2 py-3 text-xs text-danger">{userVisibleErrorMessage(teams.error, t("loadFailed"))}</p>
      : teams.isPending ? <p className="px-2 py-3 text-xs text-muted">{t("loading")}</p>
      : <nav aria-label={t("chooseTeam")}>
        {entries?.map(team => <TeamRow key={team.teamId} team={team} onSelect={onSelect} data={error || hasNextPage ? undefined : data} />)}
        <button type="button" className="agent-control flex w-full items-center gap-3 text-xs" onClick={() => onCreate(nodeId)}>
          <Plus className="mx-2.5" aria-hidden size={16} />{t("newTeam")}
        </button>
      </nav>}
  </section>;
}

function TeamRow({ team, onSelect, data }: {
  team: AppProtocol.AgentTeam;
  onSelect: (team: AppProtocol.AgentTeam) => void;
  data: ReturnType<typeof useAgents>["data"];
}) {
  const { t } = useTranslation("agents");
  const members = teamMembers(data, team);
  const leader = members.find(member => member.role === "leader");
  return <button type="button" className="agent-list-row" onClick={() => onSelect(team)}>
    <span className="min-w-0 flex-1">
      <span className="block truncate text-sm font-medium">{team.name}</span>
      {data && <span className="mt-1 block truncate text-[11px] text-muted">
          {leader && <>{leader.name} {t("leader")} · </>}{t("memberCount", { count: members.length })}
      </span>}
    </span>
    <span className="flex -space-x-2" aria-hidden>
      {members.length ? members.slice(0, 3).map(member => <TeamAvatar key={member.agentRef.agentId} member={member} />)
        : <Users size={18} className="text-muted" />}
    </span>
    <ChevronRight aria-hidden className="text-muted" size={15} />
  </button>;
}

function TeamAvatar({ member }: { member: AppProtocol.AgentSummary }) {
  const status = useAgentActivityStatus(member.conversationSessionId);
  return <AgentAvatar interactive="live" avatar={member.metadata?.avatar ?? defaultAgentAvatar} className="!size-6" nodeId={member.agentRef.nodeId}
    status={avatarStatus(member, status)} />;
}
