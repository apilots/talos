import { selectionClasses } from "@/shared/ui/controlStyles";
import type { LucideIcon } from "lucide-react";
import {
  AppWindow, ArrowLeft, Award, Bot, Boxes, Brush, FolderGit2, GitBranch,
  RefreshCw, Search, ServerCog, Settings2, UserCircle, UserRoundCog, Users,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLayoutEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";

import {
  closePreparedExternalWindow,
  getCloudAuthUrl,
  prepareExternalAuthWindow,
  redirectToExternalUrl,
} from "@/features/auth";
import { cn } from "@/shared/lib/cn";
import { isSettingsSection, type SettingsSection } from "../hooks/useSettingsPage";

type InternalSettingsNavigationItem = {
  id: SettingsSection;
  icon: LucideIcon;
  external?: false;
};

type ExternalSettingsNavigationItem = {
  id: "account";
  icon: LucideIcon;
  external: true;
};

type SettingsNavigationItem = InternalSettingsNavigationItem | ExternalSettingsNavigationItem;

type SettingsNavigationProps = {
  activeSection: SettingsSection;
  canOpenAccount: boolean;
  canManageConfig: boolean;
};

const personalNavigation: SettingsNavigationItem[] = [
  { id: "profile", icon: UserCircle },
  { id: "general", icon: Settings2 },
  { id: "account", icon: UserCircle, external: true },
  { id: "appearance", icon: Brush },
  { id: "models", icon: Bot },
  { id: "agent-providers", icon: Users },
  { id: "personalization", icon: UserRoundCog },
];

const extensionNavigation: SettingsNavigationItem[] = [
  { id: "web-search", icon: Search },
  { id: "browser", icon: AppWindow },
  { id: "mcp-servers", icon: Boxes },
];

const codingNavigation: SettingsNavigationItem[] = [
  { id: "git", icon: GitBranch },
  { id: "worktrees", icon: FolderGit2 },
];

const advancedNavigation: SettingsNavigationItem[] = [
  { id: "server", icon: ServerCog },
];

const aboutNavigation: SettingsNavigationItem[] = [
  { id: "updates", icon: RefreshCw },
  { id: "contributors", icon: Award },
];

export function SettingsNavigation({ activeSection, canManageConfig, canOpenAccount }: SettingsNavigationProps) {
  const { t } = useTranslation(["settings", "common"]);
  const [accountOpenError, setAccountOpenError] = useState(false);
  const navigationRef = useRef<HTMLElement>(null);

  useLayoutEffect(() => {
    navigationRef.current?.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: "nearest" });
  }, [activeSection, canManageConfig]);

  const visiblePersonalNavigation = canManageConfig
    ? personalNavigation
    : personalNavigation.filter((item) => item.id !== "models" && item.id !== "agent-providers");
  const visibleExtensionNavigation = canManageConfig
    ? extensionNavigation
    : extensionNavigation.filter((item) => item.id !== "web-search");
  const openAccount = () => {
    const preparedWindow = prepareExternalAuthWindow();
    setAccountOpenError(false);
    void getCloudAuthUrl()
      .then((cloudAuthUrl) => {
        const targetUrl = new URL("/account", cloudAuthUrl).toString();
        redirectToExternalUrl(targetUrl, preparedWindow);
      })
      .catch((error: unknown) => {
        closePreparedExternalWindow(preparedWindow);
        setAccountOpenError(true);
        console.error("Failed to open Cloud account management.", error);
      });
  };

  return (
    <aside className="flex h-full min-h-0 w-full flex-col border-r border-divider bg-sidebar px-4 py-5">
      <Link
        className="mb-7 inline-flex shrink-0 items-center gap-2 rounded-[var(--radius-control)] px-2 py-2 text-sm text-muted transition hover:bg-hover hover:text-ink"
        to="/"
      >
        <ArrowLeft size={15} />
        <span>{t("settings:backToApp")}</span>
      </Link>
      <nav ref={navigationRef} className="min-h-0 scroll-py-12 space-y-1 overflow-y-auto overscroll-contain">
        <NavigationGroup
          activeSection={activeSection}
          canOpenAccount={canOpenAccount}
          items={visiblePersonalNavigation}
          label={t("settings:navigation.personal")}
          onAccountClick={openAccount}
        />
        <NavigationGroup
          activeSection={activeSection}
          canOpenAccount={canOpenAccount}
          items={visibleExtensionNavigation}
          label={t("settings:navigation.extensions")}
          onAccountClick={openAccount}
        />
        {canManageConfig ? (
          <NavigationGroup
            activeSection={activeSection}
            canOpenAccount={canOpenAccount}
            items={codingNavigation}
            label={t("settings:navigation.coding")}
            onAccountClick={openAccount}
          />
        ) : null}
        <NavigationGroup
          activeSection={activeSection}
          canOpenAccount={canOpenAccount}
          items={advancedNavigation}
          label={t("settings:navigation.advanced")}
          onAccountClick={openAccount}
        />
        <NavigationGroup
          activeSection={activeSection}
          canOpenAccount={canOpenAccount}
          items={aboutNavigation.filter((item) => isSettingsSection(item.id))}
          label={t("settings:navigation.about")}
          onAccountClick={openAccount}
        />
      </nav>
      {accountOpenError ? (
        <p className="px-3 text-xs leading-5 text-danger" role="alert">
          {t("settings:account.openError")}
        </p>
      ) : null}
    </aside>
  );
}

function NavigationGroup({
  activeSection,
  canOpenAccount,
  items,
  label,
  onAccountClick,
}: {
  activeSection: SettingsSection;
  canOpenAccount: boolean;
  items: SettingsNavigationItem[];
  label: string;
  onAccountClick: () => void;
}) {
  const { t } = useTranslation("settings");

  return (
    <section aria-label={label} className="mb-4">
      <div className="mb-2 px-2 text-xs font-medium text-muted">{label}</div>
      <div className="space-y-1">
        {items.map((item) => {
          const Icon = item.icon;
          const isCurrent = item.external ? false : activeSection === item.id;
          const className = cn(
            "flex items-center gap-3 rounded-[var(--radius-control)] px-3 py-2.5 text-sm transition focus-visible:ring-2 focus-visible:ring-brand/30",
            isCurrent ? selectionClasses.selected : selectionClasses.idle,
            item.external && "disabled:cursor-not-allowed disabled:opacity-55",
          );

          if (item.external) {
            return (
              <button
                className={className}
                disabled={!canOpenAccount}
                key={item.id}
                onClick={onAccountClick}
                type="button"
              >
                <Icon aria-hidden="true" size={16} />
                <span>{t(`sections.${item.id}`)}</span>
              </button>
            );
          }

          return (
            <Link
              aria-current={isCurrent ? "page" : undefined}
              className={className}
              key={item.id}
              to={item.id === "profile" ? "/settings" : `/settings/${item.id}`}
            >
              <Icon aria-hidden="true" size={16} />
              <span>{t(`sections.${item.id}`)}</span>
            </Link>
          );
        })}
      </div>
    </section>
  );
}
