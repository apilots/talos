import * as Select from "@radix-ui/react-select";
import type { AppProtocol } from "@talos/sdk-core";
import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import { Check, ChevronDown, LayoutGrid, Monitor } from "lucide-react";
import { useTranslation } from "react-i18next";
import { computerStatus } from "../computers/computer-model";

export function AgentComputerFilter({ nodes, localId, runtime, value, onValueChange }: {
  nodes: AppProtocol.NodeInfo[];
  localId?: string;
  runtime?: TalosRuntimeState;
  value: string;
  onValueChange: (value: string) => void;
}) {
  const { t } = useTranslation("agents");
  const { t: computerText } = useTranslation("computers");
  const selected = nodes.find(node => node.nodeId === value);
  const label = value === "all" ? t("allComputers") : selected?.nodeId === localId ? computerText("local") : selected?.displayName;
  return <Select.Root value={value} onValueChange={onValueChange}>
    <Select.Trigger aria-label={t("filterComputer")} className="agent-computer-filter">
      <Select.Value>{label}</Select.Value><Select.Icon asChild><ChevronDown aria-hidden size={12} /></Select.Icon>
    </Select.Trigger>
    <Select.Portal><Select.Content className="agent-computer-menu" position="popper" align="start" sideOffset={8} collisionPadding={12}>
      <Select.Viewport><Select.Group>
        <Select.Label className="agent-computer-menu-heading">{t("computer")}</Select.Label>
        <Select.Item className="agent-computer-option" value="all">
          <LayoutGrid aria-hidden size={14} /><Select.ItemText>{t("allComputersOption")}</Select.ItemText><Select.ItemIndicator className="agent-computer-check"><Check aria-hidden size={14} /></Select.ItemIndicator>
        </Select.Item>
        {nodes.map(node => {
          const local = node.nodeId === localId;
          const status = computerStatus(node, local, runtime);
          return <Select.Item className="agent-computer-option" key={node.nodeId} value={node.nodeId}>
            <Monitor aria-hidden size={14} /><span className="agent-computer-option-text"><Select.ItemText>{local ? computerText("local") : node.displayName}</Select.ItemText><span className="agent-computer-caption">{local ? node.displayName : computerText(status.label)}</span></span><Select.ItemIndicator className="agent-computer-check"><Check aria-hidden size={14} /></Select.ItemIndicator>
          </Select.Item>;
        })}
      </Select.Group></Select.Viewport>
    </Select.Content></Select.Portal>
  </Select.Root>;
}
