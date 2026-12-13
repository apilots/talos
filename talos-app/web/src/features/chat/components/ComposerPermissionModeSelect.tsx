import { Shield, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UserPermissionMode } from "@talos/sdk-browser";

import { confirmPermissionMode } from "../model-selection";
import { ComposerDropdown } from "./ComposerDropdown";

interface ComposerPermissionModeSelectProps {
  defaultMode?: UserPermissionMode;
  disabled: boolean;
  onChange: (mode: UserPermissionMode | null) => void;
  value: UserPermissionMode | null;
}

export function ComposerPermissionModeSelect({
  defaultMode,
  disabled,
  onChange,
  value,
}: ComposerPermissionModeSelectProps) {
  const { t } = useTranslation("chat");
  if (!defaultMode) {
    return <span className="px-2 text-xs text-muted">{t(value ?? "permissionUnavailable")}</span>;
  }
  return (
    <ComposerDropdown
      disabled={disabled}
      header={t("agentAccessMode")}
      items={[
        {
          value: "default",
          label: t("defaultPermission", { mode: t(defaultMode) }),
          icon: <Shield size={13} />,
        },
        {
          value: "askForApproval",
          label: t("askForApproval"),
          description: t("askForApprovalDescription"),
          icon: <Shield size={13} />,
        },
        {
          value: "approveForMe",
          label: t("approveForMe"),
          description: t("approveForMeDescription"),
          icon: <Shield size={13} />,
        },
        {
          value: "fullAccess",
          label: t("fullAccess"),
          description: t("fullAccessDescription"),
          icon: <TriangleAlert size={13} />,
        },
      ]}
      menuClassName="w-[320px] max-w-[calc(100vw-2rem)]"
      onChange={(item) => {
        const mode = item === "default" ? null : item as UserPermissionMode;
        if (mode === value) return;
        if (!confirmPermissionMode(mode ?? defaultMode, t)) return;
        onChange(mode);
      }}
      value={value ?? "default"}
    />
  );
}
