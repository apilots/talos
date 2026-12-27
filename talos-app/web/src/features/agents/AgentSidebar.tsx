import { useState, type Ref } from "react";
import { ChevronDown, Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import type { useComputers } from "../computers/hooks";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentComputerFilter } from "./AgentComputerFilter";
import { AgentSidebarRow } from "./AgentSidebarRow";
import { AgentTeamPicker } from "./AgentTeamPicker";
import type { useAgents } from "./queries";

export function AgentSidebar({ selectedStatus, selected, onSelect, onCreate, createRef, agents, computers, filter, setFilter, query, setQuery, teams, teamId, setTeamId, onCreateTeam }: {
  agents: ReturnType<typeof useAgents>;
  computers: Pick<ReturnType<typeof useComputers>, "list" | "localId" | "nodes" | "runtime">;
  filter: string;
  setFilter: (value: string) => void;
  query: string;
  setQuery: (value: string) => void;
  selectedStatus?: import("./agent-status").AgentActivityStatus;
  selected?: AppProtocol.AgentRef;
  onSelect: (ref: AppProtocol.AgentRef) => void;
  onCreate: () => void;
  createRef?: Ref<HTMLButtonElement>;
  teams?: AppProtocol.AgentTeam[];
  teamId?: string;
  setTeamId?: (value: string) => void;
  onCreateTeam?: () => void;
}) {
  const { t } = useTranslation("agents");
  const [expanded, setExpanded] = useState(true);
  const entries = agents.data?.pages.flatMap(page => page.data) ?? [];
  const latestPage = agents.data?.pages[agents.data.pages.length - 1];
  const unavailableComputers = latestPage?.unavailableComputers ?? [];
  const isAggregated = Boolean(agents.data?.pages.some(page => page.aggregated));
  const multipleComputers = computers.nodes.length > 1;
  const nameCounts = new Map<string, number>();
  for (const entry of entries) {
    nameCounts.set(entry.name, (nameCounts.get(entry.name) ?? 0) + 1);
  }
  return <aside aria-label={t("title")} className="agents-sidebar bg-sidebar">
    <div className="mb-4 flex items-start justify-between gap-2 px-2">
      <div className="min-w-0 flex-1">
        <h1 className="mb-1 text-[15px] font-semibold">{t("title")}</h1>
        <AgentComputerFilter localId={computers.localId} nodes={computers.nodes} onValueChange={setFilter} runtime={computers.runtime} value={filter} />
        {computers.list.hasNextPage ? <button className="mt-1 text-[11px] text-muted underline" disabled={computers.list.isFetchingNextPage} onClick={() => void computers.list.fetchNextPage()} type="button">{t("moreComputers")}</button> : null}
      </div>
      <button aria-label={t("newAgent")} className="agent-add-button" onClick={onCreate} ref={createRef} type="button"><Plus aria-hidden size={18} /></button>
    </div>
    {teams && teams.length > 0 && setTeamId ? <AgentTeamPicker onCreateTeam={onCreateTeam} onValueChange={setTeamId} teams={teams} value={teamId ?? "all"} /> : null}
    <label className="agent-sidebar-search">
      <Search aria-hidden size={14} />
      <input aria-label={t("search")} className="w-full min-w-0 bg-transparent text-xs text-ink outline-none placeholder:text-muted" onChange={event => setQuery(event.target.value)} placeholder={t("search")} type="search" value={query} />
    </label>
    <button aria-controls="agent-sidebar-list" aria-expanded={expanded} className="agent-list-heading" onClick={() => setExpanded(open => !open)} type="button">{t("recent")}<ChevronDown aria-hidden className={expanded ? "" : "-rotate-90"} size={12} /></button>
    <div hidden={!expanded} id="agent-sidebar-list">
    {agents.error ? <p className="px-2 py-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(agents.error, t("loadFailed"))}</p> : null}
    {agents.isPending ? <p className="px-2 py-3 text-sm text-muted">{t("loading")}</p> : null}
    {unavailableComputers.length > 0 ? (
      <div className="mb-2 rounded-lg border border-border bg-surface/60 px-2.5 py-2 text-[11px] text-muted" role="status">
        <p className="font-medium text-ink">{t("unavailableComputersTitle", { count: unavailableComputers.length })}</p>
        <ul className="mt-1 space-y-0.5">
          {unavailableComputers.map(item => (
            <li className="truncate" key={item.computerId}>
              {t(item.reason === "offline" ? "computerOfflineItem" : "computerUnreachableItem", { name: item.computerName })}
            </li>
          ))}
        </ul>
      </div>
    ) : null}
    <nav aria-label={t("chooseAgent")} className="space-y-1">
      {entries.map(entry => {
        const active = selected?.nodeId === entry.agentRef.nodeId && selected.agentId === entry.agentRef.agentId;
        const computerName = computers.nodes.find(node => node.nodeId === entry.agentRef.nodeId)?.displayName;
        const qualifyName = (filter === "all" && (isAggregated || multipleComputers)) || (nameCounts.get(entry.name) ?? 0) > 1;
        return <AgentSidebarRow selectedStatus={active ? selectedStatus : undefined} active={active} agent={entry} computerName={computerName} key={JSON.stringify(entry.agentRef)} onSelect={onSelect} qualifyName={qualifyName} />;
      })}
    </nav>
    {agents.data && !entries.length ? <p className="px-2 py-6 text-sm text-muted">{t(query || filter !== "all" ? "noMatches" : "noAgents")}</p> : null}
    {agents.hasNextPage ? <button className="mt-4 px-2 text-xs text-muted underline" disabled={agents.isFetchingNextPage} onClick={() => void agents.fetchNextPage()} type="button">{t("loadMore")}</button> : null}
    </div>
  </aside>;
}
