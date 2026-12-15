import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { createElectronAppServerClient } from "@talos/sdk-app-server/desktop";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useCopyText } from "@/shared/hooks/useCopyText";
import { Button } from "@/shared/ui/Button";

const installWorker = "curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --component worker";

export function ComputerConnectHelp({ scope }: { scope: string }) {
  const { t } = useTranslation("computers");
  const { copy, copied } = useCopyText(installWorker);
  const [copyFailed, setCopyFailed] = useState(false);
  const queries = useQueryClient();
  const reconnect = useMutation({
    mutationFn: async () => {
      const bridge = getDesktopBridge();
      if (bridge) await createElectronAppServerClient(bridge).desktop.enrollWorker({});
    },
    onSuccess: () => queries.invalidateQueries({ queryKey: ["talos", scope] }),
  });
  return (
    <div id="computer-connect-help" className="cmp-notice">
      <p>{t("addHelp")}</p>
      {getDesktopBridge() ? <Button variant="secondary" className="mt-3" disabled={reconnect.isPending} onClick={() => reconnect.mutate()}>{t("recover")}</Button> : null}
      {reconnect.error ? <p role="alert" className="mt-3 text-danger">{userVisibleErrorMessage(reconnect.error, t("loadError"))}</p> : null}
      <p className="mt-3">{t("workerInstall")}</p>
      <div className="mt-1 flex items-center gap-2">
        <code className="min-w-0 select-all break-all">{installWorker}</code>
        <Button
          variant="secondary"
          className="shrink-0 px-2 py-1 text-xs"
          onClick={() => {
            setCopyFailed(false);
            void copy().catch(() => setCopyFailed(true));
          }}
        >
          {copied ? t("workerCopied") : t("workerCopy")}
        </Button>
      </div>
      {copyFailed ? <p role="alert">{t("workerCopyFailed")}</p> : null}
    </div>
  );
}
