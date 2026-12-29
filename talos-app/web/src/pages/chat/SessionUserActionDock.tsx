import type { PendingUserAction } from "@talos/sdk-browser";
import { UserActionDock, useSubmitUserActionMutation } from "@/features/chat";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";

export function SessionUserActionDock({ sessionId, nodeId, action, turnId }: {
  sessionId: string; nodeId?: string; action?: PendingUserAction; turnId?: string;
}) {
  const submit = useSubmitUserActionMutation(sessionId, nodeId);
  return <UserActionDock
    action={action}
    disabled={!turnId || submit.isPending || action?.state !== "pending"}
    error={submit.error ? userVisibleErrorMessage(submit.error, "Failed to submit the response.") : undefined}
    onSubmit={response => {
      if (action && turnId) submit.mutate({ turnId, actionId: action.actionId, response });
    }}
  />;
}
