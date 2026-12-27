import type { AppProtocol } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";

export function SwarmMembersTab({ task }: { task: AppProtocol.SwarmTaskSnapshot }) {
  const { t } = useTranslation("swarm");
  const { members } = task.plan;
  return (
    <div className="space-y-2 p-4">
      {members.map(member => {
        const state = task.progress.find(item => item.memberId === member.memberId)?.state ?? "pending";
        return (
          <article key={member.memberId} className="rounded-lg border border-divider bg-card p-3 text-xs">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="font-mono font-medium text-ink">@{member.name}</span>
              <Badge>{t(`role.${member.role}`)}</Badge>
              <Badge tone={state === "failed" ? "danger" : state === "completed" ? "success" : "default"}>
                {t(`progress.${state}`)}
              </Badge>
            </div>
            <p className="mt-1 text-muted">{member.responsibility}</p>
            {member.dependsOn.length > 0 && <p className="mt-1 text-muted">
              {t("dependsOn")}: {member.dependsOn.map(id => members.find(item => item.memberId === id)?.name ?? id).join(", ")}
            </p>}
          </article>
        );
      })}
    </div>
  );
}
