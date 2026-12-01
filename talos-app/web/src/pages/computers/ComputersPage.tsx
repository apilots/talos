import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { GitBranch, List, Plus, Search } from "lucide-react";
import {
  ComputerGraph,
  ComputerDirectoryError,
  ComputerConnectHelp,
  ComputerTopologyList,
  ComputerInspector,
  ComputerServiceDetails,
  useComputerTopology,
  inspectedComputerId,
  type ComputerInspection,
} from "@/features/computers";
import { apiErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import "./computers.css";

export function ComputersPage() {
  const { t, i18n } = useTranslation(["computers", "common"]);
  const navigate = useNavigate();
  const [search, setSearch] = useState("");
  const [view, setView] = useState<"topology" | "list">("topology");
  const [help, setHelp] = useState(false);
  const [inspection, setInspection] = useState<ComputerInspection>();
  const {
    computers, query, list, managedStatus, managedId, managed, managedNode,
    controlPlane, controlPlaneHealth, localNode, directoryNodes, nodes, accountTotal, matchedTotal,
    personal, cloud,
  } = useComputerTopology(search);
  const inspectedId = inspectedComputerId(inspection, computers.scope, nodes, computers.localId, managedId, Boolean(list.error));
  const inspect = (nodeId: string | null) => setInspection({
    scope: computers.scope,
    target: nodeId === null ? { kind: "controlPlane" }
      : { kind: nodeId === managedId ? "managed" : "computer", nodeId },
  });
  const open = (id: string) => {
    if (id === managedId) {
      void navigate("/talo");
      return;
    }
    computers.select(id);
    void navigate("/");
  };
  const loaded = matchedTotal === undefined ? "—" : t("computers:loadedComputers", {
    loaded: nodes.length,
    total: matchedTotal,
    count: matchedTotal,
  });
  const matches = query && matchedTotal !== undefined && accountTotal !== undefined
    ? t("computers:matchedComputers", { matched: matchedTotal, total: accountTotal })
    : undefined;
  return (
    <div className="cmp-page">
      <div className="cmp-breadcrumb">
        Talos <span>/</span> {t("computers:title")}
      </div>
      <header className="cmp-page-heading">
        <div>
          <h1>
            {t("computers:title")}
            <span>.</span>
          </h1>
          <p>{t("computers:managementSubtitle")}</p>
        </div>
        <Button
          onClick={() => setHelp(!help)}
          aria-expanded={help}
          aria-controls="computer-connect-help"
        >
          <Plus size={16} aria-hidden="true" />
          {t("computers:add")}
        </Button>
      </header>
      {help ? <ComputerConnectHelp scope={computers.scope} /> : null}
      <section className="cmp-overview" aria-label={t("computers:title")}>
        <span>
          <strong>
            {accountTotal?.toLocaleString(i18n.language) ?? "—"}
          </strong>{" "}
          {t("computers:title")}
        </span>
        <span>
          <i className="cmp-dot is-online" />
          <strong>
            {list.data && !list.error
              ? nodes.filter((node) => node.available).length
              : "—"}
          </strong>
          {t("computers:onlineInView")}
        </span>
      </section>
      {computers.runtime?.error ? (
        <p role="alert" className="cmp-notice text-danger">
          {apiErrorMessage(computers.runtime.error)}
        </p>
      ) : null}
      {managedStatus.isEnabled && (managedStatus.error || managed.error) ? (
        <ComputerDirectoryError
          error={managedStatus.error ?? managed.error}
          pending={managedStatus.isFetching || managed.isFetching}
          onRetry={() => void (managedStatus.error ? managedStatus.refetch() : managed.refetch())}
        />
      ) : null}
      <div className="cmp-tools">
        <div className="cmp-search-area">
          <label className="cmp-search">
            <Search size={16} aria-hidden="true" />
            <input
              aria-label={t("computers:search")}
              placeholder={t("computers:search")}
              value={search}
              onChange={(event) => setSearch(event.target.value)}
            />
          </label>
          <span className={matches ? "cmp-search-results" : "sr-only"} role="status">{matches}</span>
        </div>
        <div className="cmp-segments" aria-label={t("computers:viewMode")}>
          <button
            type="button"
            aria-pressed={view === "topology"}
            onClick={() => setView("topology")}
          >
            <GitBranch size={14} aria-hidden="true" />
            {t("computers:topologyView")}
          </button>
          <button
            type="button"
            aria-pressed={view === "list"}
            onClick={() => setView("list")}
          >
            <List size={14} aria-hidden="true" />
            {t("computers:listView")}
          </button>
        </div>
      </div>
      <div className="cmp-content">
        <section className="cmp-panel">
          <div className="cmp-panel-heading">
            <div>
              <h2>
                {t(
                  view === "topology"
                    ? "computers:topologyTitle"
                    : "computers:title",
                )}
              </h2>
            </div>
          </div>
          {list.error ? (
            <ComputerDirectoryError error={list.error} pending={list.isFetching} onRetry={() => void list.refetch()} />
          ) : null}
          {list.isPending ? (
            <p role="status" className="cmp-empty">
              {t("common:loading")}
            </p>
          ) : view === "topology" ? (
            <ComputerGraph
              key={computers.scope}
              directoryAvailable={!list.error}
              personal={personal}
              cloud={cloud}
              localId={localNode?.nodeId}
              localRuntime={computers.runtime}
              selectedId={inspectedId}
              controlPlaneSelected={!inspectedId}
              controlPlane={controlPlane}
              controlPlaneStatus={controlPlaneHealth.status}
              onInspect={inspect}
              onInspectControlPlane={() => inspect(null)}
            />
          ) : (
            <ComputerTopologyList
              nodes={nodes}
              localId={localNode?.nodeId}
              localRuntime={computers.runtime}
              selectedId={inspectedId}
              onInspect={inspect}
            />
          )}
          {list.data && list.hasNextPage ? (
            <button
              type="button"
              className="cmp-load-more"
              disabled={list.isFetchingNextPage}
              onClick={() => void list.fetchNextPage()}
            >
              {t("common:showMore")} · {loaded}
            </button>
          ) : null}
          <footer className="cmp-canvas-footer">
            <span>{t("computers:inspectHint")}</span>
          </footer>
        </section>
        <aside
          className="cmp-panel cmp-inspector"
          aria-label={t("computers:manage")}
        >
          {inspectedId ? (
            <ComputerInspector
              key={`${computers.scope}:${inspectedId}`}
              nodeId={inspectedId}
              listedNode={inspectedId === managedId
                ? managedNode : directoryNodes.find((node) => node.nodeId === inspectedId)}
              localId={localNode?.nodeId}
              localNode={localNode}
              localRuntime={computers.runtime}
              controlPlane={controlPlane ?? "—"}
              onOpen={open}
              onDeleted={() => inspect(null)}
            />
          ) : (
            <ComputerServiceDetails controlPlane={controlPlane} health={controlPlaneHealth} />
          )}
        </aside>
      </div>
    </div>
  );
}
