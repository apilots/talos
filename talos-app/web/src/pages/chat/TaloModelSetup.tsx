import { TalosApiError } from "@talos/sdk-browser";
import { ArrowUpRight, Info } from "lucide-react";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { TaloModelConfigDialog } from "@/features/computers";

export function taloModelSetup(nodeId: string | undefined, error: unknown) {
  if (!nodeId || !(error instanceof TalosApiError) || error.apiError.localization?.type !== "defaultModelNotConfigured") {
    return null;
  }
  return <TaloModelSetup key={nodeId} nodeId={nodeId} />;
}

function TaloModelSetup({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation("computers");
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  return (
    <div className="mb-2 flex flex-wrap items-center justify-end gap-x-3 pr-1.5 text-[13px] leading-[22px]">
      <span role="status" className="inline-flex items-center gap-1.5 text-muted">
        <Info size={15} aria-hidden="true" />
        {t("errors:detail.defaultModelNotConfigured")}
      </span>
      <button ref={trigger} type="button" onClick={() => setOpen(true)}
        className="inline-flex items-center gap-1 rounded text-brand font-semibold hover:underline focus-visible:outline-brand">
        {t("talo.setUpModel")}
        <ArrowUpRight size={15} aria-hidden="true" />
      </button>
      {open && <TaloModelConfigDialog nodeId={nodeId} fallbackFocusRef={trigger} onClose={() => setOpen(false)} />}
    </div>
  );
}
