import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import { Award, ExternalLink, IdCard, RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";

import { BrowserFrame, useBrowserSurface } from "@/features/web-preview";
import { cn } from "@/shared/lib/cn";
import { openExternalUrl } from "@/shared/lib/open-external";
import { selectionClasses } from "@/shared/ui/controlStyles";
import {
  DEFAULT_CONTRIBUTOR_HANDLE,
  buildContributorCardUrl,
  buildContributorsWallUrl,
  sanitizeContributorHandle,
  withEmbedTheme,
} from "./urls";

type ContributorsTab = "wall" | "card";

const TABS: readonly ContributorsTab[] = ["wall", "card"];
const TRUSTED_OFFICIAL_SANDBOX =
  "allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads";

/** Independent contributors embed module with its own WAI-ARIA tab navigation. */
export function ContributorsEmbedView({
  locale,
  uiTheme,
}: {
  locale: "en" | "zh-CN";
  uiTheme: "dark" | "light";
}) {
  const { t } = useTranslation("settings");
  const baseId = useId();
  const tabRefs = useRef<Record<ContributorsTab, HTMLButtonElement | null>>({
    wall: null,
    card: null,
  });

  const [activeTab, setActiveTab] = useState<ContributorsTab>("wall");
  const [handle, setHandle] = useState(DEFAULT_CONTRIBUTOR_HANDLE);
  const [handleDraft, setHandleDraft] = useState(DEFAULT_CONTRIBUTOR_HANDLE);
  const [externalError, setExternalError] = useState(false);
  const [invalidHandle, setInvalidHandle] = useState(false);
  const [revision, setRevision] = useState(0);
  const [observedUrl, setObservedUrl] = useState<string | null>(null);

  const targetUrl = activeTab === "wall"
    ? buildContributorsWallUrl(locale)
    : buildContributorCardUrl(handle, locale);
  const canonicalUrl = observedUrl ?? targetUrl;
  const embedUrl = withEmbedTheme(targetUrl, uiTheme);

  useEffect(() => {
    setObservedUrl(null);
  }, [targetUrl]);

  const handleNativeNavigate = useCallback((nextUrl: string) => {
    try {
      const parsed = new URL(nextUrl);
      const clean = `${parsed.origin}${parsed.pathname}`;
      setObservedUrl(clean);
    } catch {
      // Ignore non-URL navigation notifications.
    }
  }, []);

  const surface = useBrowserSurface(embedUrl, handleNativeNavigate);

  const wallTabId = `${baseId}-tab-wall`;
  const cardTabId = `${baseId}-tab-card`;
  const panelId = `${baseId}-panel`;

  const selectTab = (next: ContributorsTab, moveFocus = false) => {
    setObservedUrl(null);
    if (next === activeTab) {
      setRevision(value => value + 1);
    } else {
      setActiveTab(next);
    }
    if (moveFocus) {
      tabRefs.current[next]?.focus();
    }
  };

  const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") nextIndex = (index + 1) % TABS.length;
    else if (event.key === "ArrowLeft") nextIndex = (index - 1 + TABS.length) % TABS.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = TABS.length - 1;
    if (nextIndex === null) return;
    event.preventDefault();
    selectTab(TABS[nextIndex], true);
  };

  const handleApplyHandle = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const cleaned = sanitizeContributorHandle(handleDraft);
    if (!cleaned) {
      setInvalidHandle(true);
      return;
    }
    setInvalidHandle(false);
    setObservedUrl(null);
    setHandleDraft(cleaned);
    setHandle(cleaned);
  };

  const handleRefresh = () => {
    if (surface.native) {
      surface.command("reload");
      return;
    }
    setRevision(value => value + 1);
  };

  return (
    <section
      aria-label={t("contributors.regionLabel")}
      className="flex min-h-[720px] flex-col gap-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--radius-panel)] border border-border/80 bg-card/[0.82] px-4 py-3">
        <div className="flex flex-wrap items-center gap-3">
          <div
            aria-label={t("contributors.tabsLabel")}
            className="inline-flex items-center gap-1 rounded-[var(--radius-control)] border border-border/75 bg-surface p-1"
            role="tablist"
          >
            {TABS.map((tab, index) => {
              const selected = activeTab === tab;
              const Icon = tab === "wall" ? Award : IdCard;
              return (
                <button
                  aria-controls={panelId}
                  aria-selected={selected}
                  className={cn(
                    "inline-flex items-center gap-2 rounded-[calc(var(--radius-control)-2px)] px-3 py-1.5 text-xs font-medium transition",
                    selected ? selectionClasses.selected : selectionClasses.idle,
                  )}
                  id={tab === "wall" ? wallTabId : cardTabId}
                  key={tab}
                  onClick={() => selectTab(tab)}
                  onKeyDown={(event) => handleTabKeyDown(event, index)}
                  ref={(node) => {
                    tabRefs.current[tab] = node;
                  }}
                  role="tab"
                  tabIndex={selected ? 0 : -1}
                  type="button"
                >
                  <Icon aria-hidden="true" size={14} />
                  <span>{t(`contributors.tabs.${tab}`)}</span>
                </button>
              );
            })}
          </div>

          {activeTab === "card" ? (
            <form className="flex items-center gap-1.5" onSubmit={handleApplyHandle}>
              <label className="sr-only" htmlFor={`${baseId}-handle`}>
                {t("contributors.handleLabel")}
              </label>
              <div className="flex h-8 items-center rounded-[var(--radius-control)] border border-border bg-background px-2.5 focus-within:border-selectedBorder">
                <span aria-hidden="true" className="text-xs text-muted">@</span>
                <input
                  aria-invalid={invalidHandle}
                  autoComplete="off"
                  className="w-32 bg-transparent pl-1 text-xs text-ink outline-none placeholder:text-muted/65"
                  id={`${baseId}-handle`}
                  onChange={(event) => {
                    setHandleDraft(event.target.value);
                    setInvalidHandle(false);
                  }}
                  placeholder={t("contributors.handlePlaceholder")}
                  spellCheck={false}
                  type="text"
                  value={handleDraft}
                />
              </div>
              <button
                className="h-8 rounded-[var(--radius-control)] border border-border bg-surface px-2.5 text-xs font-medium text-ink transition hover:border-selectedBorder hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/40"
                type="submit"
              >
                {t("contributors.viewCard")}
              </button>
            </form>
          ) : null}
        </div>

        <div className="flex items-center gap-2">
          <button
            aria-label={t("contributors.refresh")}
            className="flex size-8 items-center justify-center rounded-full border border-border/75 bg-surface text-muted transition hover:border-selectedBorder hover:bg-hover hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/40"
            onClick={handleRefresh}
            title={t("contributors.refresh")}
            type="button"
          >
            <RotateCw aria-hidden="true" size={14} />
          </button>
          <a
            className="inline-flex h-8 items-center gap-1.5 rounded-[var(--radius-control)] border border-border/75 bg-surface px-3 text-xs font-medium text-ink transition hover:border-selectedBorder hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/40"
            onClick={(event) => {
              event.preventDefault();
              setExternalError(false);
              void openExternalUrl(canonicalUrl).catch(() => setExternalError(true));
            }}
            href={canonicalUrl}
            rel="noopener noreferrer"
            target="_blank"
            title={canonicalUrl}
          >
            <span>{t("contributors.openExternal")}</span>
            <ExternalLink aria-hidden="true" size={13} />
          </a>
        </div>
      </div>

      {externalError ? (
        <p className="px-1 text-xs text-danger" role="alert">{t("contributors.openError")}</p>
      ) : null}

      {invalidHandle ? (
        <p className="px-1 text-xs text-danger" role="alert">
          {t("contributors.invalidHandle")}
        </p>
      ) : null}

      <div
        aria-labelledby={activeTab === "wall" ? wallTabId : cardTabId}
        className="flex min-h-[640px] flex-1 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-border/80 bg-card"
        id={panelId}
        role="tabpanel"
      >
        <div className="flex items-center justify-between gap-2 border-b border-divider bg-surface px-4 py-2 text-xs text-muted">
          <span className="truncate font-mono">{canonicalUrl}</span>
        </div>
        {surface.state?.error ? (
          <p className="border-b border-divider bg-danger/5 px-4 py-2 text-xs text-danger" role="alert">
            {t("contributors.loadError")}
          </p>
        ) : null}
        <BrowserFrame
          allow="clipboard-write"
          key={surface.native ? "native" : `${embedUrl}:${revision}`}
          sandbox={TRUSTED_OFFICIAL_SANDBOX}
          surface={surface}
          title={t(`contributors.frameTitle.${activeTab}`, { handle })}
          url={embedUrl}
        />
      </div>
    </section>
  );
}
