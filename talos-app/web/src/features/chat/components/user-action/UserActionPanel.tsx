import type {
  PendingUserAction,
  UserActionResponse,
} from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { QuestionPanel } from "./QuestionPanel";
import { SandboxApprovalPanel } from "./SandboxApprovalPanel";
import { ExternalPermissionPanel } from "./ExternalPermissionPanel";
import { ExternalFormPanel } from "./ExternalFormPanel";
import { ExternalUrlPanel } from "./ExternalUrlPanel";
import { ExternalInteractionScope } from "./ExternalInteractionScope";
import { ExternalToolResultPanel } from "./ExternalToolResultPanel";

interface UserActionPanelProps {
  action: PendingUserAction;
  disabled?: boolean;
  error?: string;
  onSubmit: (response: UserActionResponse) => void;
}

export function UserActionPanel({
  action,
  disabled = false,
  error,
  onSubmit,
}: UserActionPanelProps) {
  const { t } = useTranslation("chat");
  const isActionable = action.state === "pending";
  let content;
  switch (action.params.type) {
    case "externalForm":
      content = <ExternalFormPanel key={action.actionId} disabled={disabled || !isActionable} error={error}
        onSubmit={response => onSubmit({ type: "externalForm", response })} params={action.params.params} />;
      break;
    case "externalUrl":
      content = <ExternalUrlPanel disabled={disabled || !isActionable} error={error}
        onSubmit={response => onSubmit({ type: "externalUrl", response })} params={action.params.params} />;
      break;
    case "externalPermission":
      content = (
        <ExternalPermissionPanel disabled={disabled || !isActionable} error={error}
          onSubmit={response => onSubmit({ type: "externalPermission", response })}
          params={action.params.params} />
      );
      break;
    case "question":
      content = (
        <QuestionPanel
          disabled={disabled || !isActionable}
          error={error}
          onSubmit={(answer) => onSubmit({ type: "question", response: answer })}
          params={action.params.params}
        />
      );
      break;
    case "sandboxApproval":
      content = (
        <SandboxApprovalPanel
          disabled={disabled || !isActionable}
          error={error}
          onSubmit={(decision) =>
            onSubmit({ type: "sandboxApproval", response: decision })
          }
          params={action.params.params}
        />
      );
      break;
    case "dynamicToolResult":
      if (!action.externalScope) return null;
      content = <ExternalToolResultPanel key={action.actionId} disabled={disabled || !isActionable} error={error}
        onSubmit={response => onSubmit({ type: "dynamicToolResult", response })} params={action.params.params} />;
      break;
  }
  return (
    <>
      {action.externalScope && action.params.type !== "externalPermission" && action.params.type !== "externalForm" && action.params.type !== "externalUrl"
        ? <div className="mt-3 pl-4"><ExternalInteractionScope scope={action.externalScope} /></div> : null}
      {content}
      {!isActionable ? (
        <p className="mt-2 pl-4 text-[12px] text-muted" data-user-action-state={action.state}>
          {t(`userActionState.${action.state}`)}
        </p>
      ) : null}
    </>
  );
}
