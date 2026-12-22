import { useState } from "react";
import { Laptop } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";

import { ComputerPicker, useComputers } from "@/features/computers";
import { Button } from "@/shared/ui/Button";

export function ComputerHomePage() {
  const { t } = useTranslation(["computers", "common"]);
  const { list, total, localNode, runtime, select } = useComputers();
  const navigate = useNavigate();
  const [showConnectHelp, setShowConnectHelp] = useState(false);
  const empty = list.isSuccess && total === 0 && !localNode;

  return (
    <div className="h-full overflow-y-auto px-5 pb-8 pt-10 sm:px-6 sm:pt-16">
      <section className="mx-auto w-full max-w-[512px]" aria-label={t("computers:home.title")}>
        <h1 className="text-[24px] font-semibold tracking-tight text-ink">{t("computers:home.chooser")}</h1>
        <div id="computer-panel-personal" className="py-6">
          {empty ? (
            <div className="flex items-start gap-3">
              <span className="flex size-11 shrink-0 items-center justify-center rounded-xl border border-border bg-surface text-accent">
                <Laptop size={22} aria-hidden="true" />
              </span>
              <div>
                <h2 className="text-base font-semibold text-ink">{t("computers:home.addPersonal")}</h2>
                <p className="mt-1 text-sm leading-6 text-muted">{t("computers:home.connectHelp")} {t("computers:home.appearsAutomatically")}</p>
              </div>
            </div>
          ) : <>
            <p className="mb-3 text-sm text-muted">{t("computers:home.chooseHelp")}</p>
            <ComputerPicker total={total} localNode={localNode} localRuntime={runtime} onSelect={(id) => { select(id); void navigate("/"); }} />
            <Button type="button" variant="ghost" className="mt-3 px-0 underline underline-offset-4" aria-expanded={showConnectHelp}
              aria-controls="computer-home-connect-help" onClick={() => setShowConnectHelp(open => !open)}>
              {t("computers:home.addPersonal")}
            </Button>
            <p id="computer-home-connect-help" className="mt-2 text-sm leading-6 text-muted" hidden={!showConnectHelp}>
              {t("computers:home.connectHelp")} {t("computers:home.appearsAutomatically")}
            </p>
          </>}
        </div>
      </section>
    </div>
  );
}
