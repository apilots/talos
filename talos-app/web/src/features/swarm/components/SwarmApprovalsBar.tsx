import type { AppProtocol } from "@talos/sdk-browser";
import { ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";

interface SwarmApprovalsBarProps {
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  pendingApprovalCount: number;
  onResolveMember: (member: AppProtocol.SwarmMemberInfo) => void;
}

export function SwarmApprovalsBar({
  members,
  pendingApprovalCount,
  onResolveMember,
}: SwarmApprovalsBarProps) {
  const { t } = useTranslation("swarm");
  const pendingMembers = members.filter(
    (member) =>
      member.activityState === "pausedApproval" || Boolean(member.pendingActionId),
  );
  const count = Math.max(pendingApprovalCount, pendingMembers.length);

  if (count === 0) {
    return null;
  }

  return (
    <section
      role="region"
      aria-label={t("approvals.bannerTitle", { count })}
      data-swarm-approvals-bar="true"
      className="border-b border-warning/30 bg-warning/10 px-4 py-3 text-xs text-ink"
    >
      <div className="flex items-center gap-2 font-medium text-warning">
        <ShieldAlert aria-hidden="true" className="shrink-0" size={15} />
        <span>{t("approvals.bannerTitle", { count })}</span>
      </div>
      {pendingMembers.length > 0 ? (
        <ul className="mt-2 space-y-1.5">
          {pendingMembers.map((member) => (
            <li
              key={member.memberName}
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-warning/25 bg-card/80 px-2.5 py-1.5"
            >
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="font-mono font-medium text-ink">@{member.memberName}</span>
                  <Badge tone="warning" className="px-1.5 py-0 text-[10px]">
                    {t(`role.${member.role}`)}
                  </Badge>
                </div>
                {member.pauseReason ? (
                  <p className="mt-0.5 truncate text-[11px] text-muted">{member.pauseReason}</p>
                ) : member.pendingTurnId || member.pendingActionId ? (
                  <p className="mt-0.5 truncate font-mono text-[11px] text-muted">
                    {t("approvals.turnAction", {
                      turn: member.pendingTurnId ?? "—",
                      action: member.pendingActionId ?? "—",
                    })}
                  </p>
                ) : null}
              </div>
              <Button
                type="button"
                variant="secondary"
                className="h-7 shrink-0 px-2.5 py-1 text-xs"
                onClick={() => onResolveMember(member)}
              >
                {t("approvals.resolve")}
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
