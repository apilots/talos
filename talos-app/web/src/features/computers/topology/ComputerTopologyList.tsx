import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import { computerPlatform } from "../computer-model";
import { computerStatus } from "../computer-model";

interface Props {
  nodes: AppProtocol.NodeInfo[];
  localId?: string;
  localRuntime?: TalosRuntimeState;
  selectedId?: string;
  onInspect: (id: string) => void;
}

export function ComputerTopologyList({
  nodes,
  localId,
  localRuntime,
  selectedId,
  onInspect,
}: Props) {
  const { t, i18n } = useTranslation("computers");
  return (
    <div className="cmp-table-scroll">
      <table className="cmp-table">
        <thead>
          <tr>
            <th>{t("computerName")}</th>
            <th>{t("system")}</th>
            <th>{t("executionFlow")}</th>
            <th>{t("heartbeat")}</th>
          </tr>
        </thead>
        <tbody>
          {nodes.map((node) => {
            const status = computerStatus(node, node.nodeId === localId, localRuntime);
            return (
              <tr
                key={node.nodeId}
                className={selectedId === node.nodeId ? "is-selected" : ""}
                tabIndex={0}
                onClick={() => onInspect(node.nodeId)}
                onKeyDown={event => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); onInspect(node.nodeId); } }}
              >
                <td>
                  <button
                    type="button"
                    className="cmp-name-button"
                    onClick={event => { event.stopPropagation(); onInspect(node.nodeId); }}
                    aria-pressed={selectedId === node.nodeId}
                  >
                    {node.displayName}
                  </button>
                  <small className="cmp-mono">{node.nodeId}</small>
                </td>
                <td>
                  {computerPlatform(node) ?? t("systemNotReported")}
                </td>
                <td>
                  <span className="cmp-inline-status">
                    <i
                      className={`cmp-dot ${status.ready ? "is-online" : ""}`}
                    />
                    {t(status.label)}{status.remoteDisabled ? ` · ${t("remoteDisabled")}` : ""}
                  </span>
                </td>
                <td>
                  {node.lastHeartbeatAt === null
                    ? "—"
                    : new Date(node.lastHeartbeatAt * 1000).toLocaleString(i18n.language)}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {nodes.length === 0 ? (
        <p className="cmp-empty">{t("graphEmpty")}</p>
      ) : null}
    </div>
  );
}
