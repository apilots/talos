import type {
  PendingUserAction,
  UserActionResponse,
} from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { FormPanel } from "./FormPanel";
import { QuestionPanel } from "./QuestionPanel";
import { SandboxApprovalPanel } from "./SandboxApprovalPanel";
import { Button } from "@/shared/ui/Button";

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
    case "form":
      content = (
        <FormPanel
          disabled={disabled || !isActionable}
          error={error}
          onSubmit={(response) => onSubmit({ type: "form", response })}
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
    case "externalPermission": {
      const params = action.params.params;
      const toolTitle = params.subject?.type === "toolCall" ? params.subject.title : null;
      content = (
        <section className="mt-3 border-l-2 border-warning/55 pl-4" data-user-action="external-permission">
          <p className="break-words text-sm font-semibold text-ink">{params.title}</p>
          {params.description && params.description !== params.title ? (
            <p className="mt-1 max-h-64 overflow-y-auto whitespace-pre-wrap break-words text-sm text-muted">
              {params.description}
            </p>
          ) : null}
          {params.subject?.type === "command" ? (
            <div className="mt-3 overflow-x-auto rounded-[var(--radius-control)] bg-surface/90 px-3 py-2 font-mono text-[12px]">
              <div className="text-muted">{params.subject.cwd}</div>
              <div>{params.subject.command}</div>
            </div>
          ) : toolTitle && toolTitle !== params.title && toolTitle !== params.description ? (
            <p className="mt-2 break-words text-sm text-muted">{toolTitle}</p>
          ) : null}
          <div className="mt-3 flex flex-wrap gap-2">
            {params.options.map((option) => (
              <Button
                disabled={disabled || !isActionable}
                key={option.id}
                onClick={() => onSubmit({ type: "externalPermission", response: { type: "selectedOption", optionId: option.id } })}
                type="button"
                variant="secondary"
              >
                {option.label}
              </Button>
            ))}
            <Button
              disabled={disabled || !isActionable}
              onClick={() => onSubmit({ type: "externalPermission", response: { type: "cancelled" } })}
              type="button"
              variant="ghost"
            >
              {t("sandboxDecision.cancel")}
            </Button>
          </div>
          {error ? <p className="mt-2 text-[12px] text-danger">{error}</p> : null}
        </section>
      );
      break;
    }
    case "dynamicToolResult":
      return null;
  }
  return (
    <>
      {content}
      {!isActionable ? (
        <p className="mt-2 pl-4 text-[12px] text-muted" data-user-action-state={action.state}>
          {t(`userActionState.${action.state}`)}
        </p>
      ) : null}
    </>
  );
}
