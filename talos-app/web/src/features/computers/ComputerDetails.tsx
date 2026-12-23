import type { AppProtocol } from "@talos/sdk-core";
import { ComputerFacts } from "./ComputerFacts";
import { computerPlatform } from "./computer-model";
import { useTranslation } from "react-i18next";

/** Read-only Computer metadata. Management actions remain owned by the page. */
export function ComputerDetails({ node, connectionsHub }: { node: AppProtocol.NodeInfo; connectionsHub: string }) {
  const { t, i18n } = useTranslation("computers");
  const info = node.systemInfo;
  const timestamp = (value: number | null) => value ? new Date(value * 1_000).toLocaleString(i18n.language) : undefined;
  const rows: [string, string | number | undefined | null][] = [
    ["system", computerPlatform(node)],
    ["architecture", info?.architecture], ["hostname", info?.hostname], ["processor", info?.cpuModel],
    ["cpuCount", info?.logicalCpuCount || undefined],
    ["memory", info?.memoryBytes ? `${(info.memoryBytes / 1024 ** 3).toLocaleString(i18n.language, { maximumFractionDigits: 1 })} GiB` : undefined],
    ["board", info?.boardModel], ["graphics", info?.graphics.join(", ") || undefined],
    ["runtimeVersion", info?.runtimeVersion], ["heartbeat", timestamp(node.lastHeartbeatAt)],
    ["created", timestamp(node.createdAt)], ["updated", timestamp(node.updatedAt)],
    ["owner", node.ownerUserId], ["controlPlane", connectionsHub], ["nodeId", node.nodeId],
  ];
  return <div className="text-sm">
    <ComputerFacts
      className="divide-y divide-border"
      rowClassName="grid grid-cols-[minmax(0,0.85fr)_minmax(0,1.15fr)] items-start gap-x-4 gap-y-1 py-2.5 text-xs leading-5"
      labelClassName="min-w-0 text-muted"
      valueClassName="min-w-0 [overflow-wrap:anywhere] text-right font-medium text-ink"
      rows={rows.map(([label, value]) => [label, label === "nodeId" ? <span className="font-mono">{value || "N/A"}</span> : value === "" || value == null ? "N/A" : value])}
    />
    <details className="border-t border-border py-3">
      <summary className="cursor-pointer text-muted">{info ? t("networkCount", { count: info.networkInterfaces.length }) : `${t("network")} · N/A`}</summary>
      <dl className="mt-2 space-y-2">
        {!info?.networkInterfaces.length ? <div><dt>{t("network")}</dt><dd>N/A</dd></div> : null}
        {info?.networkInterfaces.map((network) => <div key={network.name} className="grid grid-cols-[minmax(0,0.85fr)_minmax(0,1.15fr)] gap-4 text-xs leading-5">
          <dt className="text-muted">{network.name}</dt>
          <dd className="min-w-0 [overflow-wrap:anywhere] text-right font-mono text-xs">{network.macAddress}</dd>
        </div>)}
      </dl>
    </details>
  </div>;
}
