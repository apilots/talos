import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { ChevronDown, FolderGit2, GitCommitHorizontal, SlidersHorizontal } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { compactWorktreePath, shortRev } from "../swarmPresentation";
import { SwarmMemberDrawer } from "./SwarmMemberDrawer";

interface SwarmMemberDetailMetaProps {
  member: AppProtocol.SwarmMemberInfo;
  models?: ReadonlyArray<ModelInfo>;
  switchingModel?: boolean;
  sendingMessage?: boolean;
  sentConfirmation?: boolean;
  actionError?: unknown;
  onSwitchModel?: (selection: AppProtocol.ModelSelection) => void;
  onSendMessage?: (message: string, onDone: () => void) => void;
  onJumpToBoardSeq?: (seq: number) => void;
}

export function SwarmMemberDetailMeta({
  member,
  models = [],
  switchingModel = false,
  sendingMessage = false,
  sentConfirmation = false,
  actionError,
  onSwitchModel,
  onSendMessage,
  onJumpToBoardSeq,
}: SwarmMemberDetailMetaProps) {
  const { t } = useTranslation("swarm");
  const [drawerOpen, setDrawerOpen] = useState(false);

  const modelId = member.modelSelection?.modelRef.id;
  const worktreePill = compactWorktreePath(member.worktreeCheckoutRoot);
  const landedChip = shortRev(member.landedRev);
  const hasDrawer = Boolean(onSwitchModel && onSendMessage);

  return (
    <div
      data-member-detail-meta={member.memberName}
      className="space-y-2 border-b border-divider bg-surface/40 px-4 py-2.5 text-xs"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        {modelId ? (
          <Badge className="px-1.5 py-0 font-mono text-[10px]">{modelId}</Badge>
        ) : null}
        {worktreePill ? (
          <span
            title={member.worktreeCheckoutRoot ?? undefined}
            className="inline-flex items-center gap-1 rounded-md bg-surface px-2 py-0.5 font-mono text-[11px] text-muted"
          >
            <FolderGit2 aria-hidden="true" size={11} />
            {worktreePill}
          </span>
        ) : null}
        {landedChip ? (
          <span className="inline-flex items-center gap-1 rounded-md bg-success/15 px-2 py-0.5 font-mono text-[11px] text-success">
            <GitCommitHorizontal aria-hidden="true" size={11} />
            {t("members.landed", { rev: landedChip })}
          </span>
        ) : null}
        <div className="ml-auto flex items-center gap-2">
          {member.lastPostSeq > 0 ? (
            <button
              type="button"
              aria-label={t("members.jumpToBoardSeq", { seq: member.lastPostSeq })}
              onClick={() => onJumpToBoardSeq?.(member.lastPostSeq)}
              className="font-mono text-[11px] text-brand tabular-nums hover:underline"
            >
              #{member.lastPostSeq}
            </button>
          ) : (
            <span className="font-mono text-[11px] text-muted tabular-nums">
              {t("members.noPostYet")}
            </span>
          )}
          {hasDrawer ? (
            <Button
              type="button"
              variant="ghost"
              aria-expanded={drawerOpen}
              className="h-6 px-2 py-0.5 text-[11px] text-muted"
              onClick={() => setDrawerOpen((prev) => !prev)}
            >
              <SlidersHorizontal aria-hidden="true" size={11} />
              {drawerOpen ? t("members.hideActions") : t("members.actionsDrawer")}
              <ChevronDown
                aria-hidden="true"
                size={11}
                className={drawerOpen ? "rotate-180 transition" : "transition"}
              />
            </Button>
          ) : null}
        </div>
      </div>

      {member.pauseReason ? (
        <p className="text-[11px] text-warning">{member.pauseReason}</p>
      ) : null}

      {member.ownedPaths.length > 0 ? (
        <p className="truncate font-mono text-[11px] text-muted">
          {t("overview.ownedPaths")}: {member.ownedPaths.join(", ")}
        </p>
      ) : null}

      {actionError ? (
        <p role="alert" className="rounded-lg bg-danger/10 px-2.5 py-1.5 text-xs text-danger">
          {userVisibleErrorMessage(actionError, t("errors.actionFailed"))}
        </p>
      ) : null}

      {drawerOpen && onSwitchModel && onSendMessage ? (
        <SwarmMemberDrawer
          member={member}
          models={models}
          onSendMessage={onSendMessage}
          onSwitchModel={onSwitchModel}
          sendingMessage={sendingMessage}
          sentConfirmation={sentConfirmation}
          switchingModel={switchingModel}
        />
      ) : null}
    </div>
  );
}
