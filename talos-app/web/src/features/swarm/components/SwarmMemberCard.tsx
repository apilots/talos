import type { SwarmMemberInfo } from "../view";
import { ChevronDown, Eye, FolderGit2, GitCommitHorizontal, ShieldAlert, SlidersHorizontal } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { compactWorktreePath, memberActivityTone, shortRev } from "../swarmPresentation";
import { SwarmMemberDrawer } from "./SwarmMemberDrawer";

interface SwarmMemberCardProps {
  sessionId: string;
  swarmId: string;
  member: SwarmMemberInfo;
  focused?: boolean;
  onInspect: () => void;
  onJumpToBoardSeq?: (seq: number) => void;
}

export function SwarmMemberCard({
  sessionId,
  swarmId,
  member,
  focused = false,
  onInspect,
  onJumpToBoardSeq,
}: SwarmMemberCardProps) {
  const { t } = useTranslation("swarm");
  const [drawerOpen, setDrawerOpen] = useState(focused);

  useEffect(() => {
    if (focused) setDrawerOpen(true);
  }, [focused]);

  const worktreePill = compactWorktreePath(member.worktreeCheckoutRoot);
  const landedChip = shortRev(member.landedRev);
  const modelId = member.modelSelection?.modelRef.id;

  if (member.progress) {
    return (
      <article data-swarm-member={member.memberName}
        className={cn("flex flex-wrap items-center gap-2 rounded-xl border bg-card p-3", focused ? "border-brand" : "border-border")}>
        <span className="font-mono font-semibold">@{member.memberName}</span>
        <Badge>{t(`role.${member.role}`)}</Badge>
        <Badge tone={member.progress === "failed" ? "danger" : member.completed ? "success" : "default"}>
          {t(`progress.${member.progress}`)}
        </Badge>
      </article>
    );
  }

  return (
    <article
      data-swarm-member={member.memberName}
      data-focused={focused ? "true" : undefined}
      onClick={(event) => {
        if (
          event.target instanceof Element &&
          event.target.closest("button, a, input, select, textarea, label, form, [data-member-drawer]")
        ) {
          return;
        }
        onInspect();
      }}
      className={cn(
        "cursor-pointer space-y-2 rounded-xl border bg-card p-3 transition-shadow hover:border-brand/50",
        focused ? "border-brand bg-brand/5 ring-2 ring-brand/40" : "border-border",
      )}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={onInspect}
          className="font-mono text-sm font-semibold text-ink hover:text-brand hover:underline"
        >
          @{member.memberName}
        </button>
        <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
        {member.workspaceMode && <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>}
        <Badge tone={memberActivityTone(member.activityState)} className="px-1.5 py-0 text-[10px]">
          {t(`activity.${member.activityState}`)}
        </Badge>
        {modelId ? <Badge className="px-1.5 py-0 font-mono text-[10px]">{modelId}</Badge> : null}
        {member.lastPostSeq > 0 ? (
          <button
            type="button"
            aria-label={t("members.jumpToBoardSeq", { seq: member.lastPostSeq })}
            onClick={() => onJumpToBoardSeq?.(member.lastPostSeq)}
            className="ml-auto font-mono text-[11px] text-brand tabular-nums hover:underline"
          >
            {t("members.lastPost", { seq: member.lastPostSeq })}
          </button>
        ) : (
          <span className="ml-auto font-mono text-[11px] text-muted tabular-nums">
            {t("members.noPostYet")}
          </span>
        )}
      </div>

      {member.pauseReason ? <p className="text-[11px] text-warning">{member.pauseReason}</p> : null}

      {worktreePill || landedChip ? (
        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted">
          {worktreePill ? (
            <span
              title={member.worktreeCheckoutRoot ?? undefined}
              className="inline-flex items-center gap-1 rounded-md bg-surface px-2 py-0.5"
            >
              <FolderGit2 aria-hidden="true" size={11} />
              {worktreePill}
            </span>
          ) : null}
          {landedChip ? (
            <span className="inline-flex items-center gap-1 rounded-md bg-success/15 px-2 py-0.5 text-success">
              <GitCommitHorizontal aria-hidden="true" size={11} />
              {t("members.landed", { rev: landedChip })}
            </span>
          ) : null}
        </div>
      ) : null}

      {member.ownedPaths.length > 0 ? (
        <p className="truncate font-mono text-[11px] text-muted">
          {t("overview.ownedPaths")}: {member.ownedPaths.join(", ")}
        </p>
      ) : null}
      {member.exclusions.length > 0 ? (
        <p className="truncate font-mono text-[11px] text-muted">
          {t("overview.exclusions")}: {member.exclusions.join(", ")}
        </p>
      ) : null}

      <div className="flex flex-wrap items-center gap-2 pt-0.5">
        <Button
          type="button"
          variant={member.activityState === "pausedApproval" ? "primary" : "secondary"}
          className="h-7 px-2.5 py-1 text-xs"
          onClick={onInspect}
        >
          {member.activityState === "pausedApproval" ? (
            <><ShieldAlert aria-hidden="true" size={12} />{t("members.resolveApproval")}</>
          ) : (
            <><Eye aria-hidden="true" size={12} />{t("members.viewTranscript")}</>
          )}
        </Button>
        <Button
          type="button"
          variant="ghost"
          aria-expanded={drawerOpen}
          className="ml-auto h-7 px-2 py-1 text-xs text-muted"
          onClick={() => setDrawerOpen((prev) => !prev)}
        >
          <SlidersHorizontal aria-hidden="true" size={12} />
          {drawerOpen ? t("members.hideActions") : t("members.actionsDrawer")}
          <ChevronDown aria-hidden="true" size={12} className={drawerOpen ? "rotate-180 transition" : "transition"} />
        </Button>
      </div>

      {drawerOpen ? (
        <SwarmMemberDrawer
          member={member}
          sessionId={sessionId}
          swarmId={swarmId}
        />
      ) : null}
    </article>
  );
}
