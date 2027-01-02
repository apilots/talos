import { useEffect, useState } from "react";

import { useModelsQuery } from "@/features/chat";
import { useConnectionSettings } from "@/features/connection";
import { getDesktopBridge } from "@/shared/api/desktop-client";

const settingsSections = [
  "profile",
  "general",
  "appearance",
  "agent-providers",
  "models",
  "personalization",
  "web-search",
  "browser",
  "mcp-servers",
  "git",
  "worktrees",
  "server",
  "updates",
  "contributors",
] as const;

export type SettingsSection = (typeof settingsSections)[number];

export function isSettingsSection(section?: string): section is SettingsSection {
  if (!settingsSections.some((id) => id === section)) return false;
  return section !== "updates" || (import.meta.env.VITE_TALOS_DESKTOP === "1" && Boolean(getDesktopBridge()?.updates));
}

export function useSettingsPage() {
  const { connection, setConnection, uiTheme, setUiTheme, locale, setLocale } = useConnectionSettings();
  const [draft, setDraft] = useState(connection);
  const [desktopNotifications, setDesktopNotifications] = useState(true);
  const models = useModelsQuery();

  useEffect(() => {
    setDraft(connection);
  }, [connection]);

  return {
    connection,
    setConnection,
    uiTheme,
    setUiTheme,
    locale,
    setLocale,
    draft,
    setDraft,
    desktopNotifications,
    setDesktopNotifications,
    models,
  };
}

export type SettingsPageState = ReturnType<typeof useSettingsPage>;
