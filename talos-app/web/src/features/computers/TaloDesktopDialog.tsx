import { useRef, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { DialogTitle } from "@/shared/ui/Dialog";
import { ComputerDesktop } from "./ComputerDesktop";
import { TaloEmblem, TaloModalDialog, restoreDialogFocus } from "./talo-lifecycle";

interface TaloDesktopDialogProps {
  nodeId: string | undefined;
  open: boolean;
  returnFocusRef?: RefObject<HTMLElement | null>;
  onOpenChange: (open: boolean) => void;
}

export function TaloDesktopDialog({ nodeId, open, returnFocusRef, onOpenChange }: TaloDesktopDialogProps) {
  const { t } = useTranslation("computers");
  const closeRef = useRef<HTMLButtonElement>(null);

  if (!nodeId) return null;

  return (
    <TaloModalDialog
      open={open}
      onOpenChange={onOpenChange}
      contentClassName="flex max-h-[92dvh] max-w-[min(960px,94vw)] flex-col overflow-hidden p-0"
      headerClassName="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-divider bg-surface px-4"
      title={
        <div className="flex min-w-0 items-center gap-2.5">
          <TaloEmblem size={22} />
          <DialogTitle className="truncate text-sm font-semibold text-ink">
            {t("talo.desktopTitle")}
          </DialogTitle>
        </div>
      }
      closeAriaLabel={t("talo.closeDesktop")}
      closeRef={closeRef}
      onCloseAutoFocus={(event) => restoreDialogFocus(event, returnFocusRef)}
    >
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {open ? (
          <ComputerDesktop
            nodeId={nodeId}
            expanded
            onExitInput={() => closeRef.current?.focus()}
          />
        ) : null}
      </div>
    </TaloModalDialog>
  );
}
