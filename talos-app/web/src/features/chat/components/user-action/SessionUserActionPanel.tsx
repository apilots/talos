import type { PendingUserAction } from "@talos/sdk-browser";

import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useSubmitUserActionMutation } from "../../hooks/useChatQueries";
import { UserActionPanel } from "./UserActionPanel";

/** Each request owns its submission state, including concurrent live approvals. */
export function SessionUserActionPanel({ sessionId, turnId, action, disabled }: {
  sessionId: string;
  turnId?: string;
  action: PendingUserAction;
  disabled: boolean;
}) {
  const submission = useSubmitUserActionMutation(sessionId);
  return (
    <UserActionPanel
      action={action}
      disabled={disabled || !turnId || submission.isPending}
      error={submission.error
        ? userVisibleErrorMessage(submission.error, "Failed to submit the response.")
        : undefined}
      onSubmit={(response) => {
        if (turnId) submission.mutate({ turnId, actionId: action.actionId, response });
      }}
    />
  );
}
