import type { Ref } from "react";
import { ArrowLeft, Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import type { useComputers } from "../computers/hooks";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentSidebarRow } from "./AgentSidebarRow";
import { AgentTeamPicker } from "./AgentTeamPicker";
import { teamMembers, type useAgents } from "./queries";

export function AgentSidebar({ memberStatuses, selectedStatus, selected, onSelect, onCreate, createRef, agents, computers, query, setQuery, team, onTeam, onCreateTeam }: {
  agents: ReturnType<typeof useAgents>;
  computers: Pick<ReturnType<typeof useComputers>, "list" | "nodes">;
  query: string;
  setQuery: (value: string) => void;
  memberStatuses?: ReadonlyMap<string, import("./agent-status").AgentActivityStatus>;
  selectedStatus?: import("./agent-status").AgentActivityStatus;
  selected?: AppProtocol.AgentRef;
  onSelect: (ref: AppProtocol.AgentRef) => void;
  onCreate: () => void;
  createRef?: Ref<HTMLButtonElement>;
  team?: AppProtocol.AgentTeam;
  onTeam: (team?: AppProtocol.AgentTeam) => void;
  onCreateTeam: (nodeId: string) => void;
}) {
  const { t } = useTranslation("agents");
  if (!team) return <aside aria-label={t("teams")} className="agents-sidebar bg-sidebar">
    <h1 className="mb-5 px-2 text-[15px] font-semibold">{t("teams")}</h1>
    {computers.list.error ? <p role="alert" className="px-2 text-xs text-danger">{userVisibleErrorMessage(computers.list.error, t("loadFailed"))}</p>
      : computers.list.isPending ? <p className="px-2 text-xs text-muted">{t("loading")}</p>
      : !computers.nodes.length ? <p className="px-2 text-xs text-muted">{t("offline")}</p> : null}
    {computers.nodes.map(computer => <AgentTeamPicker key={computer.nodeId} computer={computer} onSelect={onTeam} onCreate={onCreateTeam} />)}
    {computers.list.hasNextPage ? <button className="px-2 text-xs text-muted underline" disabled={computers.list.isFetchingNextPage} onClick={() => void computers.list.fetchNextPage()} type="button">{t("moreComputers")}</button> : null}
  </aside>;
  const entries = teamMembers(agents.data, team);
  const computer = computers.nodes.find(node => node.nodeId === team.nodeId);
  return <aside aria-label={team.name} className="agents-sidebar bg-sidebar">
    <div className="mb-4 flex items-center gap-2">
      <button aria-label={t("backToTeams")} className="agent-control" onClick={() => onTeam()} type="button"><ArrowLeft aria-hidden size={16} /></button>
      <div className="min-w-0 flex-1">
        <h1 className="truncate text-[15px] font-semibold">{team.name}</h1>
        {computer && <p className="truncate text-[11px] text-muted">{computer.displayName}</p>}
      </div>
      <button aria-label={t("newAgent")} className="agent-add-button" onClick={onCreate} ref={createRef} type="button"><Plus aria-hidden size={18} /></button>
    </div>
    <label className="agent-sidebar-search">
      <Search aria-hidden size={14} />
      <input aria-label={t("search")} className="w-full min-w-0 bg-transparent text-xs text-ink outline-none placeholder:text-muted" onChange={event => setQuery(event.target.value)} placeholder={t("search")} type="search" value={query} />
    </label>
    {agents.error ? <p className="px-2 py-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(agents.error, t("loadFailed"))}</p> : null}
    {agents.isPending ? <p className="px-2 py-3 text-sm text-muted">{t("loading")}</p> : null}
    <nav aria-label={t("chooseAgent")} className="space-y-1">
      {(["leader", "members"] as const).map(group => {
        const rows = entries.filter(entry => (entry.role === "leader") === (group === "leader"));
        return rows.length ? <section key={group} className="pb-3">
          <h2 className="px-2 text-xs text-muted">{t(group)}</h2>
          {rows.map(entry => {
            const active = selected?.nodeId === entry.agentRef.nodeId && selected.agentId === entry.agentRef.agentId;
            return <AgentSidebarRow
              selectedStatus={active ? selectedStatus : memberStatuses?.get(entry.agentRef.agentId)}
              computerAvailable={computer?.available} active={active} agent={entry}
              key={entry.agentRef.agentId} onSelect={onSelect} />;
          })}
        </section> : null;
      })}
    </nav>
    {agents.data && !entries.length ? <p className="px-2 py-6 text-sm text-muted">{t(query ? "noMatches" : "noAgents")}</p> : null}
    {agents.hasNextPage ? <button className="mt-4 px-2 text-xs text-muted underline" disabled={agents.isFetchingNextPage} onClick={() => void agents.fetchNextPage()} type="button">{t("loadMore")}</button> : null}
  </aside>;
}
