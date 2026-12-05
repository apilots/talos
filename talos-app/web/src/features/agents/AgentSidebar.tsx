import { useState, type Ref } from "react";
import { ChevronDown, Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import type { useComputers } from "../computers/hooks";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentComputerFilter } from "./AgentComputerFilter";
import { AgentSidebarRow } from "./AgentSidebarRow";
import type { useAgents } from "./queries";

export function AgentSidebar({ selected, onSelect, onCreate, createRef, agents, computers, filter, setFilter, query, setQuery }: {
  agents: ReturnType<typeof useAgents>;
  computers: Pick<ReturnType<typeof useComputers>, "list" | "localId" | "nodes" | "runtime">;
  filter: string;
  setFilter: (value: string) => void;
  query: string;
  setQuery: (value: string) => void;
  selected?: AppProtocol.AgentRef;
  onSelect: (ref: AppProtocol.AgentRef) => void;
  onCreate: () => void;
  createRef?: Ref<HTMLButtonElement>;
}) {
  const { t } = useTranslation("agents");
  const [expanded, setExpanded] = useState(true);
  const entries = agents.data?.pages.flatMap(page => page.data) ?? [];
  return <aside aria-label={t("title")} className="agents-sidebar bg-sidebar">
    <div className="mb-4 flex items-start justify-between gap-2 px-2">
      <div className="min-w-0 flex-1">
        <h1 className="mb-1 text-[15px] font-semibold">{t("title")}</h1>
        <AgentComputerFilter localId={computers.localId} nodes={computers.nodes} onValueChange={setFilter} runtime={computers.runtime} value={filter} />
        {computers.list.hasNextPage ? <button className="mt-1 text-[11px] text-muted underline" disabled={computers.list.isFetchingNextPage} onClick={() => void computers.list.fetchNextPage()} type="button">{t("moreComputers")}</button> : null}
      </div>
      <button aria-label={t("newAgent")} className="agent-add-button" onClick={onCreate} ref={createRef} type="button"><Plus aria-hidden size={18} /></button>
    </div>
    <label className="agent-sidebar-search">
      <Search aria-hidden size={14} />
      <input aria-label={t("search")} className="w-full min-w-0 bg-transparent text-xs text-ink outline-none placeholder:text-muted" onChange={event => setQuery(event.target.value)} placeholder={t("search")} type="search" value={query} />
    </label>
    <button aria-controls="agent-sidebar-list" aria-expanded={expanded} className="agent-list-heading" onClick={() => setExpanded(open => !open)} type="button">{t("recent")}<ChevronDown aria-hidden className={expanded ? "" : "-rotate-90"} size={12} /></button>
    <div hidden={!expanded} id="agent-sidebar-list">
    {agents.error ? <p className="px-2 py-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(agents.error, t("loadFailed"))}</p> : null}
    {agents.isPending ? <p className="px-2 py-3 text-sm text-muted">{t("loading")}</p> : null}
    <nav aria-label={t("chooseAgent")} className="space-y-1">
      {entries.map(entry => {
        const active = selected?.nodeId === entry.agentRef.nodeId && selected.agentId === entry.agentRef.agentId;
        return <AgentSidebarRow active={active} agent={entry} computerName={computers.nodes.find(node => node.nodeId === entry.agentRef.nodeId)?.displayName} key={JSON.stringify(entry.agentRef)} onSelect={onSelect} />;
      })}
    </nav>
    {agents.data && !entries.length ? <p className="px-2 py-6 text-sm text-muted">{t(query || filter !== "all" ? "noMatches" : "noAgents")}</p> : null}
    {agents.hasNextPage ? <button className="mt-4 px-2 text-xs text-muted underline" disabled={agents.isFetchingNextPage} onClick={() => void agents.fetchNextPage()} type="button">{t("loadMore")}</button> : null}
    </div>
  </aside>;
}
