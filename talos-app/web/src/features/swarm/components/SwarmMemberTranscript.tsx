import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { ArrowLeft } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  UserActionPanel,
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
  member: AppProtocol.SwarmMemberInfo;
  computerId: string;
  models?: ReadonlyArray<ModelInfo>;
  switchingModel?: boolean;
  sendingMessage?: boolean;
  sentConfirmation?: boolean;
  actionError?: unknown;
  onSwitchModel?: (selection: AppProtocol.ModelSelection) => void;
  onSendMessage?: (message: string, onDone: () => void) => void;
  onJumpToBoardSeq?: (seq: number) => void;
  onBack: () => void;
  onApprovalResolved?: () => void;
}

export function SwarmMemberTranscript({
  member,
  computerId,
  models,
  switchingModel,
  sendingMessage,
  sentConfirmation,
  actionError,
  onSwitchModel,
  onSendMessage,
  onJumpToBoardSeq,
  onBack,
  onApprovalResolved,
}: SwarmMemberTranscriptProps) {
  const { t } = useTranslation("swarm");
  const { blocks, history, active, disconnected, retryTimeline } = useChildTranscript(
    member.sessionId,
    computerId,
  );
  const streamPendingAction = useAppStore(
    (state) => state.streams[member.sessionId]?.pendingUserAction,
  );
  const activeTurn = active.data?.activeTurn;
  const fallbackAction =
    activeTurn?.pendingInput?.type === "userAction" ? activeTurn.pendingInput.action : undefined;
  const pendingUserAction = streamPendingAction ?? fallbackAction;
  const turnId = member.pendingTurnId ?? activeTurn?.identity.turnId;
  const submitAction = useSubmitUserActionMutation(member.sessionId);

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
        <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>
        <Badge tone={memberActivityTone(member.activityState)} className="ml-auto px-1.5 py-0 text-[10px]">
          {t(`activity.${member.activityState}`)}
        </Badge>
      </header>
      <SwarmMemberDetailMeta
        actionError={actionError}
        member={member}
        models={models}
        onJumpToBoardSeq={onJumpToBoardSeq}
        onSendMessage={onSendMessage}
        onSwitchModel={onSwitchModel}
        sendingMessage={sendingMessage}
        sentConfirmation={sentConfirmation}
        switchingModel={switchingModel}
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
        {blocks.length > 0 || pendingUserAction ? (
          <MessageList
            blocks={blocks}
            emptyDetail=""
            emptyTitle=""
            pendingUserAction={pendingUserAction}
            renderUserAction={(action) => (
              <UserActionPanel
                action={action}
                disabled={submitAction.isPending || action.state !== "pending"}
                error={
                  submitAction.error
                    ? userVisibleErrorMessage(submitAction.error, t("errors.actionFailed"))
                    : undefined
                }
                onSubmit={(response) => {
                  if (!turnId) return;
                  submitAction.mutate(
                    { turnId, actionId: action.actionId, response },
                    { onSuccess: () => onApprovalResolved?.() },
                  );
                }}
              />
            )}
          />
        ) : !history.error && !active.error ? (
          <p className="text-xs text-muted">{t("members.transcriptLoading")}</p>
        ) : null}
      </div>
    </div>
  );
}
