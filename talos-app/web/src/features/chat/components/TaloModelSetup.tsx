import { ArrowUpRight, Info } from "lucide-react";
import { type RefObject, useState } from "react";
import { useTranslation } from "react-i18next";

import { TaloModelConfigDialog } from "@/features/computers";

export function TaloModelSetup({ nodeId, required, editorRef }: {
  nodeId: string;
  required: boolean;
  editorRef: RefObject<HTMLTextAreaElement | null>;
}) {
  const { t } = useTranslation("computers");
  const [open, setOpen] = useState(false);
  return (
    <>
      {required && (
        <div className="mb-2 flex flex-wrap items-center justify-end gap-x-3 pr-1.5 text-[13px] leading-[22px]">
          <span role="status" className="inline-flex items-center gap-1.5 text-muted">
            <Info size={15} aria-hidden="true" />
            {t("talo.noModel")}
          </span>
          <button type="button" onClick={() => setOpen(true)}
            className="inline-flex items-center gap-1 rounded text-brand font-semibold hover:underline focus-visible:outline-brand">
            {t("talo.setUpModel")}
            <ArrowUpRight size={15} aria-hidden="true" />
          </button>
        </div>
      )}
      {open && <TaloModelConfigDialog nodeId={nodeId} fallbackFocusRef={editorRef} onClose={() => setOpen(false)} />}
    </>
  );
}
