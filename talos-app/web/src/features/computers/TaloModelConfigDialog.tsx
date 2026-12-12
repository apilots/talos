import type { RefObject } from "react";
import { useTranslation } from "react-i18next";

import { SettingsModelsSection } from "@/features/settings";
import { DialogTitle } from "@/shared/ui/Dialog";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { TaloModalDialog } from "./talo-lifecycle";

/** Mount on open so focus returns to the launcher in either the chat or console. */
export function TaloModelConfigDialog({ nodeId, fallbackFocusRef, onClose }: {
  nodeId: string;
  fallbackFocusRef: RefObject<HTMLElement | null>;
  onClose: () => void;
}) {
  const { t } = useTranslation("computers");
  const returnFocus = useDialogFocusReturn(fallbackFocusRef);

  return (
    <TaloModalDialog
      open
      onOpenChange={(open) => { if (!open) onClose(); }}
      contentClassName="max-h-[88dvh] max-w-[820px] overflow-y-auto"
      title={
        <DialogTitle className="text-base font-semibold text-ink">
          {t("talo.modelConfig")}
        </DialogTitle>
      }
      closeAriaLabel={t("talo.closeModelConfig")}
      onCloseAutoFocus={returnFocus}
    >
      <SettingsModelsSection nodeId={nodeId} />
    </TaloModalDialog>
  );
}
