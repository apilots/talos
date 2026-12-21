import * as Popover from "@radix-ui/react-popover";
import { SlidersHorizontal } from "lucide-react";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

interface Props {
  permissions?: ReactNode;
  provider?: ReactNode;
  usage?: ReactNode;
}

export function ComposerMoreOptions({ permissions, provider, usage }: Props) {
  const { t } = useTranslation(["chat", "agents"]);
  if (!permissions && !provider && !usage) return null;
  const label = t("chat:moreOptions");
  return (
    <Popover.Root>
      <Popover.Trigger aria-label={label} className="flex size-8 shrink-0 items-center justify-center rounded-full text-muted hover:bg-hover data-[state=open]:bg-selected">
        <SlidersHorizontal aria-hidden size={16} />
      </Popover.Trigger>
      <Popover.Anchor aria-hidden className="pointer-events-none absolute inset-0" />
      <Popover.Portal>
        <Popover.Content
          aria-label={label} side="top" align="start" sideOffset={8} collisionPadding={12}
          onOpenAutoFocus={(event) => {
            // Focusing the usage indicator would immediately cover the other options with its tooltip.
            event.preventDefault();
            if (event.target instanceof HTMLElement) event.target.focus({ preventScroll: true });
          }}
          className="z-[1000] w-[var(--radix-popover-trigger-width)] outline-none divide-y divide-divider rounded-2xl border border-border bg-card px-3 py-1 text-xs text-ink shadow-panel"
        >
          {provider && <div className="flex min-h-11 items-center justify-between gap-2"><span>{t("agents:provider")}</span>{provider}</div>}
          {permissions && <div className="flex min-h-11 items-center justify-between gap-2"><span>{t("chat:agentAccessMode")}</span>{permissions}</div>}
          {usage && <div className="flex min-h-11 items-center justify-between gap-2"><span>{t("chat:contextUsageTitle")}</span>{usage}</div>}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
