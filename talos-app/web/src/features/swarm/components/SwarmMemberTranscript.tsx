import type { SwarmMemberInfo } from "../view";
import { ArrowLeft } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  UserActionDock,
  useChildTranscript,
  useSubmitUserActionMutation,
} from "@/features/chat";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { MessageList } from "@/widgets/message-list/MessageList";
import { memberActivityTone } from "../swarmPresentation";
import { SwarmMemberDetailMeta } from "./SwarmMemberDetailMeta";

interface SwarmMemberTranscriptProps {
  sessionId: string;
  member: SwarmMemberInfo;
  computerId: string;
  onJumpToBoardSeq?: (seq: number) => void;
  onBack: () => void;
  onApprovalResolved?: () => void;
}

export function SwarmMemberTranscript(props: SwarmMemberTranscriptProps) {
  const { t } = useTranslation("swarm");
  if (!props.member.sessionId) {
    return <div className="space-y-3 p-4 text-sm">
      <Button variant="ghost" onClick={props.onBack}>{t("members.backToRoster")}</Button>
      <p>{t("members.privateTranscript")}</p>
    </div>;
  }
  return <ChildTranscript {...props} childId={props.member.sessionId} />;
}

function ChildTranscript({
  childId,
  sessionId,
  member,
  computerId,
  onJumpToBoardSeq,
  onBack,
  onApprovalResolved,
}: SwarmMemberTranscriptProps & { childId: string }) {
  const { t } = useTranslation("swarm");
  const { blocks, history, active, disconnected, retryTimeline } = useChildTranscript(
    childId,
    computerId,
  );
  const streamPendingAction = useAppStore(
    (state) => state.streams[childId]?.pendingUserAction,
  );
  const activeTurn = active.data?.activeTurn;
  const fallbackAction =
    activeTurn?.pendingInput?.type === "userAction" ? activeTurn.pendingInput.action : undefined;
  const pendingUserAction = streamPendingAction ?? fallbackAction;
  const turnId = member.pendingTurnId ?? activeTurn?.identity.turnId;
  const submitAction = useSubmitUserActionMutation(childId);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-10 shrink-0 items-center gap-2 border-b border-divider px-3">
        <Button
          type="button"
          variant="ghost"
          className="size-8 shrink-0 p-0 text-muted"
          aria-label={t("members.backToRoster")}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" size={16} />
        </Button>
        <span className="truncate font-mono text-sm font-medium text-ink">@{member.memberName}</span>
        <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
        {member.workspaceMode && <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>}
        <Badge tone={memberActivityTone(member.activityState)} className="ml-auto px-1.5 py-0 text-[10px]">
          {t(`activity.${member.activityState}`)}
        </Badge>
      </header>
      <SwarmMemberDetailMeta
        member={member}
        onJumpToBoardSeq={onJumpToBoardSeq}
        sessionId={sessionId}
      />
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4">
        {history.error || active.error || disconnected ? (
          <Button
            type="button"
            variant="ghost"
            className="mb-3 h-8 px-2.5 text-xs"
            onClick={() => {
              void history.refetch();
              void active.refetch();
              retryTimeline();
            }}
          >
            {t("members.transcriptError")} · {t("members.retry")}
          </Button>
        ) : null}
        {submitAction.isSuccess ? (
          <p role="status" className="mb-3 rounded-lg bg-success/10 px-3 py-2 text-xs text-success">
            {t("members.approvalSubmitted")}
          </p>
        ) : null}
        {blocks.length > 0 ? (
          <MessageList
            blocks={blocks}
            emptyDetail=""
            emptyTitle=""
          />
        ) : !pendingUserAction && !history.error && !active.error ? (
          <p className="text-xs text-muted">{t("members.transcriptLoading")}</p>
        ) : null}
        <UserActionDock
          action={pendingUserAction}
          disabled={submitAction.isPending || pendingUserAction?.state !== "pending"}
          error={
            submitAction.error
              ? userVisibleErrorMessage(submitAction.error, t("errors.actionFailed"))
              : undefined
          }
          onSubmit={(response) => {
            if (!pendingUserAction || !turnId) return;
            submitAction.mutate(
              { turnId, actionId: pendingUserAction.actionId, response },
              { onSuccess: () => onApprovalResolved?.() },
            );
          }}
        />
      </div>
    </div>
  );
}
