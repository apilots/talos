import { Shield, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UserPermissionMode } from "@talos/sdk-browser";

import { confirmPermissionMode, hasPermissionChoice } from "../model-selection";
import { ComposerDropdown } from "./ComposerDropdown";

interface ComposerPermissionModeSelectProps {
  providerDefault?: boolean;
  modes?: UserPermissionMode[];
  defaultMode?: UserPermissionMode;
  disabled: boolean;
  onChange: (mode: UserPermissionMode | null) => void;
  value: UserPermissionMode | null;
}

export function ComposerPermissionModeSelect({
  providerDefault = false,
  modes,
  defaultMode,
  disabled,
  onChange,
  value,
}: ComposerPermissionModeSelectProps) {
  const { t } = useTranslation("chat");
  if ((!value || value === defaultMode) && !hasPermissionChoice(modes, defaultMode)) {
    return <span className="px-2 text-xs text-muted">{t(defaultMode ?? "permissionUnavailable")}</span>;
  }
  const supports = (mode: UserPermissionMode) => modes?.includes(mode) ?? Boolean(defaultMode);
  const inherited = defaultMode ? t("defaultPermission", { mode: t(defaultMode) }) : t(providerDefault ? "agents:providerDefault" : "agentAccessMode");
  const reset = defaultMode || providerDefault ? inherited : t("agents:useProviderDefault");
  return (
    <ComposerDropdown
      triggerLabel={value ? undefined : inherited}
      resetLabel={value ? reset : undefined}
      disabled={disabled}
      header={t("agentAccessMode")}
      items={[
        {
          value: "askForApproval",
          disabled: !supports("askForApproval"),
          label: t("askForApproval"),
          description: t("askForApprovalDescription"),
          icon: <Shield size={13} />,
        },
        {
          value: "approveForMe",
          disabled: !supports("approveForMe"),
          label: t("approveForMe"),
          description: t("approveForMeDescription"),
          icon: <Shield size={13} />,
        },
        {
          value: "fullAccess",
          disabled: !supports("fullAccess"),
          label: t("fullAccess"),
          description: t("fullAccessDescription"),
          icon: <TriangleAlert size={13} />,
        },
      ]}
      menuClassName="w-[320px] max-w-[calc(100vw-2rem)]"
      onChange={(item) => {
        const mode = item === "default" ? null : item as UserPermissionMode;
        if (mode === value) return;
        if (!confirmPermissionMode(mode ?? defaultMode, t, providerDefault)) return;
        onChange(mode);
      }}
      value={value ?? defaultMode}
    />
  );
}
