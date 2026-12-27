import * as Select from "@radix-ui/react-select";
import type { AppProtocol } from "@talos/sdk-core";
import { Check, ChevronDown, LayoutGrid, Plus, Users } from "lucide-react";
import { useTranslation } from "react-i18next";

export function AgentTeamPicker({ teams, value, onValueChange, onCreateTeam }: {
  teams: AppProtocol.AgentTeam[];
  value: string;
  onValueChange: (value: string) => void;
  onCreateTeam?: () => void;
}) {
  const { t } = useTranslation("agents");
  const selected = teams.find(team => team.teamId === value);
  const label = value === "all" ? t("allTeams") : (selected?.name ?? t("allTeams"));
  return <div className="mb-2 flex items-center gap-1.5 px-2">
    <Select.Root value={value} onValueChange={onValueChange}>
      <Select.Trigger aria-label={t("filterTeam")} className="agent-computer-filter min-w-0 flex-1 justify-between">
        <span className="flex min-w-0 items-center gap-1.5 truncate">
          <Users aria-hidden size={12} className="shrink-0 text-muted" />
          <Select.Value>{label}</Select.Value>
        </span>
        <Select.Icon asChild><ChevronDown aria-hidden size={12} /></Select.Icon>
      </Select.Trigger>
      <Select.Portal><Select.Content className="agent-computer-menu" position="popper" align="start" sideOffset={6} collisionPadding={12}>
        <Select.Viewport><Select.Group>
          <Select.Label className="agent-computer-menu-heading">{t("team")}</Select.Label>
          <Select.Item className="agent-computer-option" value="all">
            <LayoutGrid aria-hidden size={14} /><Select.ItemText>{t("allTeams")}</Select.ItemText><Select.ItemIndicator className="agent-computer-check"><Check aria-hidden size={14} /></Select.ItemIndicator>
          </Select.Item>
          {teams.map(team => (
            <Select.Item className="agent-computer-option" key={team.teamId} value={team.teamId}>
              <Users aria-hidden size={14} /><Select.ItemText>{team.name}</Select.ItemText><Select.ItemIndicator className="agent-computer-check"><Check aria-hidden size={14} /></Select.ItemIndicator>
            </Select.Item>
          ))}
        </Select.Group></Select.Viewport>
      </Select.Content></Select.Portal>
    </Select.Root>
    {onCreateTeam ? <button aria-label={t("newTeam")} className="agent-control shrink-0" onClick={onCreateTeam} title={t("newTeam")} type="button"><Plus aria-hidden size={14} /></button> : null}
  </div>;
}
