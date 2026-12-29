import { useEffect, useState } from "react";
import type { PendingUserAction, UserActionResponse } from "@talos/sdk-browser";
import { ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";

import { UserActionPanel } from "./UserActionPanel";

interface UserActionDockProps {
  permissionBadge?: string;
  action?: PendingUserAction;
  disabled?: boolean;
  error?: string;
  onSubmit: (response: UserActionResponse) => void;
}

export function UserActionDock({
  permissionBadge,
  action,
  disabled = false,
  error,
  onSubmit,
}: UserActionDockProps) {
  const { t } = useTranslation("chat");
  const [collapsedActionId, setCollapsedActionId] = useState<string>();

  useEffect(() => {
    setCollapsedActionId(undefined);
  }, [action?.actionId]);

  if (!action || action.params.type === "dynamicToolResult") {
    return null;
  }

  const isCollapsed = collapsedActionId === action.actionId;
  const summary = dockSummary(action, t("sandboxApprovalTitle"));

  return (
    <div
      className="mb-2.5 overflow-hidden rounded-[22px] border border-border bg-card shadow-panel"
      data-user-action-dock={action.params.type}
    >
      {isCollapsed ? (
        <div className="flex items-center justify-between gap-3 px-4 py-3">
          <div className="flex min-w-0 items-center gap-2.5">
            <span aria-hidden="true" className="size-2 shrink-0 rounded-full bg-warning" />
            <span className="truncate text-sm font-medium text-ink">{summary}</span>
            <span className="shrink-0 text-xs text-muted">{t("userActionDock.waitingSummary")}</span>
          </div>
          <button
            className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-border px-2.5 py-1 text-xs font-medium text-muted transition hover:bg-hover hover:text-ink"
            onClick={() => setCollapsedActionId(undefined)}
            type="button"
          >
            <span>{t("userActionDock.expand")}</span>
            <ChevronDown size={13} />
          </button>
        </div>
      ) : null}
      <div className={isCollapsed ? "hidden" : undefined}>
        <UserActionPanel
          permissionBadge={permissionBadge}
          action={action}
          disabled={disabled}
          error={error}
          key={action.actionId}
          onCollapse={() => setCollapsedActionId(action.actionId)}
          onSubmit={onSubmit}
        />
      </div>
    </div>
  );
}

function dockSummary(action: PendingUserAction, sandboxTitle: string): string {
  switch (action.params.type) {
    case "question":
      return action.params.params.question;
    case "form":
      return action.params.params.title;
    case "externalPermission":
      return action.params.params.title;
    case "sandboxApproval":
      return sandboxTitle;
    case "dynamicToolResult":
      return "";
  }
}
