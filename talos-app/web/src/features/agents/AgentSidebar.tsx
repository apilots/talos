import { useState, type Ref } from "react";
import { Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import { useComputers } from "../computers/hooks";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Select } from "@/shared/ui/Select";
import { AgentAvatar } from "./AgentAvatar";
import { AgentProviderLogo, agentProviderName } from "./AgentProviderLogo";
import { defaultAgentAvatar } from "./avatar-options";
import { useAgents } from "./queries";

export function AgentSidebar({ selected, onSelect, onCreate, createRef }: {
  selected?: AppProtocol.AgentRef;
  onSelect: (ref: AppProtocol.AgentRef) => void;
  onCreate: () => void;
  createRef?: Ref<HTMLButtonElement>;
}) {
  const { t } = useTranslation("agents");
  const computers = useComputers();
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const agents = useAgents(filter === "all" ? undefined : filter, query);
  const entries = agents.data?.pages.flatMap(page => page.data) ?? [];
  return <aside aria-label={t("title")} className="agents-sidebar bg-sidebar">
    <div className="mb-5 flex items-start justify-between gap-2 px-2">
      <div className="min-w-0">
        <h1 className="mb-1 text-[15px] font-semibold">{t("title")}</h1>
        <Select aria-label={t("filterComputer")} className="!h-7 !border-0 !bg-transparent !px-0 !text-xs !text-muted" onValueChange={setFilter} options={[{ value: "all", label: t("allComputers") }, ...computers.nodes.map(computer => ({ value: computer.nodeId, label: computer.displayName }))]} value={filter} />
        {computers.list.hasNextPage ? <button className="mt-1 text-[11px] text-muted underline" disabled={computers.list.isFetchingNextPage} onClick={() => void computers.list.fetchNextPage()} type="button">{t("moreComputers")}</button> : null}
      </div>
      <button aria-label={t("newAgent")} className="agent-control" onClick={onCreate} ref={createRef} type="button"><Plus aria-hidden size={18} /></button>
    </div>
    <label className="mb-6 flex items-center gap-2 rounded-lg border border-border/70 bg-surface/50 px-3 py-2 text-muted">
      <Search aria-hidden size={14} />
      <input aria-label={t("search")} className="w-full min-w-0 bg-transparent text-xs text-ink outline-none placeholder:text-muted focus-visible:ring-1 focus-visible:ring-brand/40" onChange={event => setQuery(event.target.value)} placeholder={t("search")} type="search" value={query} />
    </label>
    <p className="mb-2 px-2 text-[11px] font-medium text-muted">{t("recent")}</p>
    {agents.error ? <p className="px-2 py-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(agents.error, t("loadFailed"))}</p> : null}
    {agents.isPending ? <p className="px-2 py-3 text-sm text-muted">{t("loading")}</p> : null}
    <nav aria-label={t("chooseAgent")} className="space-y-1">
      {entries.map(entry => {
        const active = selected?.nodeId === entry.agentRef.nodeId && selected.agentId === entry.agentRef.agentId;
        const computer = computers.nodes.find(item => item.nodeId === entry.agentRef.nodeId);
        return <button aria-current={active ? "page" : undefined} className={`flex w-full items-center gap-3 rounded-xl px-3 py-3 text-left hover:bg-hover focus-visible:outline focus-visible:outline-brand ${active ? "bg-selected" : ""}`} key={JSON.stringify(entry.agentRef)} onClick={() => onSelect(entry.agentRef)} type="button">
          <AgentAvatar avatar={entry.metadata?.avatar ?? defaultAgentAvatar} className="!size-9" nodeId={entry.agentRef.nodeId} />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm font-medium">{entry.name}</span>
            <span className="mt-1 flex items-center gap-1.5 truncate text-[11px] text-muted"><AgentProviderLogo className="size-3" provider={entry.providerKind} /><span className="truncate">{agentProviderName(entry.providerKind)}{computer ? ` · ${computer.displayName}` : ""}</span></span>
          </span>
          <span aria-label={t(entry.available && entry.enabled ? "available" : "unavailable")} className={`size-1.5 shrink-0 rounded-full ${entry.available && entry.enabled ? "bg-success" : "bg-muted/40"}`} />
        </button>;
      })}
    </nav>
    {agents.data && !entries.length ? <p className="px-2 py-6 text-sm text-muted">{t(query || filter !== "all" ? "noMatches" : "noAgents")}</p> : null}
    {agents.hasNextPage ? <button className="mt-4 px-2 text-xs text-muted underline" disabled={agents.isFetchingNextPage} onClick={() => void agents.fetchNextPage()} type="button">{t("loadMore")}</button> : null}
  </aside>;
}
