import { ComputerDirectoryError, useCanManageComputer } from "@/features/computers";
import { useTranslation } from "react-i18next";
import { Navigate, useParams } from "react-router-dom";

import { ContributorsEmbedView } from "@/features/contributors";
import {
  SettingsPersonalizationSection,
  SettingsAppearanceSection,
  SettingsBrowserSection,
  SettingsGeneralSection,
  SettingsGitSection,
  SettingsMcpServersSection,
  SettingsModelsSection,
  SettingsAgentProvidersSection,
  SettingsNavigation,
  SettingsProfileSection,
  SettingsServerSection,
  SettingsUpdatesSection,
  SettingsWebSearchSection,
  SettingsWorktreesSection,
  isSettingsSection,
  type SettingsSection,
  useSettingsPage,
} from "@/features/settings";

export function SettingsPage() {
  const { t } = useTranslation("settings");
  const params = useParams();
  const {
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
  } = useSettingsPage();
  const requestedSection = params.section;
  const activeSection: SettingsSection = isSettingsSection(requestedSection) ? requestedSection : "profile";
  const managementPermission = useCanManageComputer();
  const canManageConfig = managementPermission === true;

  if (requestedSection && !isSettingsSection(requestedSection)) {
    return <Navigate replace to="/settings" />;
  }
  const requiresManagement =
    activeSection === "models"
    || activeSection === "agent-providers"
    || activeSection === "web-search"
    || activeSection === "git"
    || activeSection === "worktrees";
  if (requiresManagement && managementPermission === false) return <Navigate replace to="/settings" />;

  return (
    <div className="grid h-full w-full grid-cols-[320px_minmax(0,1fr)] grid-rows-[minmax(0,1fr)] overflow-hidden bg-background">
      <SettingsNavigation
        activeSection={activeSection}
        canManageConfig={canManageConfig}
        canOpenAccount={connection.authStatus === "authenticated"}
      />
      <div className="min-h-0 overflow-y-auto">
        <div className="mx-auto w-full max-w-[1040px] px-8 py-7">
          <header className="mb-8 flex min-h-8 items-center">
            <h1 className="text-sm font-medium text-ink">{t(`sections.${activeSection}`)}</h1>
          </header>
          <div className="min-w-0 space-y-5">
            {activeSection === "profile" ? <SettingsProfileSection connection={connection} /> : null}

            {activeSection === "general" ? (
              <SettingsGeneralSection
                canManageConfig={canManageConfig}
                locale={locale}
                setLocale={setLocale}
                uiTheme={uiTheme}
              />
            ) : null}

            {requiresManagement && managementPermission === undefined ? <p className="text-sm text-muted">{t("common:loading")}</p> : null}
            {requiresManagement && typeof managementPermission === "object" ? <ComputerDirectoryError {...managementPermission} /> : null}
            {canManageConfig && activeSection === "agent-providers" ? <SettingsAgentProvidersSection /> : null}
            {canManageConfig && activeSection === "models" ? <SettingsModelsSection /> : null}

            {activeSection === "personalization" ? <SettingsPersonalizationSection /> : null}

            {activeSection === "appearance" ? (
              <SettingsAppearanceSection
                desktopNotifications={desktopNotifications}
                setDesktopNotifications={setDesktopNotifications}
                setUiTheme={setUiTheme}
                uiTheme={uiTheme}
              />
            ) : null}

            {activeSection === "mcp-servers" ? <SettingsMcpServersSection /> : null}

            {activeSection === "browser" ? (
              <SettingsBrowserSection canManageConfig={canManageConfig} />
            ) : null}

            {canManageConfig && activeSection === "web-search" ? <SettingsWebSearchSection /> : null}

            {canManageConfig && activeSection === "git" ? <SettingsGitSection /> : null}

            {canManageConfig && activeSection === "worktrees" ? <SettingsWorktreesSection /> : null}

            {activeSection === "server" ? (
              <SettingsServerSection
                connection={connection}
                draft={draft}
                models={models}
                setConnection={setConnection}
                setDraft={setDraft}
                setLocale={setLocale}
              />
            ) : null}

            {activeSection === "updates" ? <SettingsUpdatesSection /> : null}

            {activeSection === "contributors" ? (
              <ContributorsEmbedView locale={locale} uiTheme={uiTheme} />
            ) : null}
          </div>
        </div>
      </div>
    </div>
  );
}
