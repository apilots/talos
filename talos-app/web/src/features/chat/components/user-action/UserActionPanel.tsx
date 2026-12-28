import type {
  PendingUserAction,
  UserActionResponse,
} from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { ExternalPermissionPanel } from "./ExternalPermissionPanel";
import { FormPanel } from "./FormPanel";
import { QuestionPanel } from "./QuestionPanel";
import { SandboxApprovalPanel } from "./SandboxApprovalPanel";

interface UserActionPanelProps {
  permissionBadge?: string;
  action: PendingUserAction;
  disabled?: boolean;
  error?: string;
  onCollapse?: () => void;
  onSubmit: (response: UserActionResponse) => void;
}

export function UserActionPanel({
  permissionBadge,
  action,
  disabled = false,
  error,
  onCollapse,
  onSubmit,
}: UserActionPanelProps) {
  const { t } = useTranslation("chat");
  const isActionable = action.state === "pending";
  const effectiveDisabled = disabled || !isActionable;
  let content;
  switch (action.params.type) {
    case "question":
      content = (
        <QuestionPanel
          disabled={effectiveDisabled}
          error={error}
          key={action.actionId}
          onCollapse={onCollapse}
          onSubmit={(answer) => onSubmit({ type: "question", response: answer })}
          params={action.params.params}
        />
      );
      break;
    case "form":
      content = (
        <FormPanel
          disabled={effectiveDisabled}
          error={error}
          key={action.actionId}
          onCollapse={onCollapse}
          onSubmit={(response) => onSubmit({ type: "form", response })}
          params={action.params.params}
        />
      );
      break;
    case "sandboxApproval":
      content = (
        <SandboxApprovalPanel
          disabled={effectiveDisabled}
          error={error}
          onCollapse={onCollapse}
          onSubmit={(decision) =>
            onSubmit({ type: "sandboxApproval", response: decision })
          }
          params={action.params.params}
        />
      );
      break;
    case "externalPermission":
      content = (
        <ExternalPermissionPanel
          permissionBadge={permissionBadge}
          disabled={effectiveDisabled}
          error={error}
          onCollapse={onCollapse}
          onSubmit={(response) => onSubmit({ type: "externalPermission", response })}
          params={action.params.params}
        />
      );
      break;
    case "dynamicToolResult":
      return null;
  }
  return (
    <>
      {content}
      {!isActionable ? (
        <p className="px-5 pb-3 text-xs text-muted" data-user-action-state={action.state}>
          {t(`userActionState.${action.state}`)}
        </p>
      ) : null}
    </>
  );
}
