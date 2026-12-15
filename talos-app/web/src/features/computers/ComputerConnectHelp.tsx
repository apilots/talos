import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { createElectronAppServerClient } from "@talos/sdk-app-server/desktop";
import { getServerTalosClient } from "@/shared/api/client";
import { withManagementTimeout } from "@/shared/api/desktop-product-owner";
import { useAppStore } from "@/shared/store/app-store";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useCopyText } from "@/shared/hooks/useCopyText";
import { Button } from "@/shared/ui/Button";

const installer = "curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --component worker --enroll";

export function ComputerConnectHelp({ scope }: { scope: string }) {
  const { t } = useTranslation("computers");
  const signedIn = useAppStore((state) => state.connection.authStatus === "authenticated");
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
      {signedIn ? <WorkerEnrollment key={scope} /> : null}
    </div>
  );
}

// Keep the one-time code out of shared query caches and discard it on account changes.
function WorkerEnrollment() {
  const { t } = useTranslation("computers");
  const [grant, setGrant] = useState<{ code: string; expiresAt: number }>();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const [copyFailed, setCopyFailed] = useState(false);
  const command = grant ? `printf '%s\\n' '${grant.code}' | (${installer}) 3<&0` : "";
  const { copy, copied } = useCopyText(command);
  useEffect(() => {
    if (!grant) return;
    const timer = setTimeout(() => setGrant(undefined), grant.expiresAt * 1000 - Date.now());
    return () => clearTimeout(timer);
  }, [grant]);

  async function issue() {
    setPending(true);
    setFailed(false);
    setCopyFailed(false);
    try {
      const server = getServerTalosClient();
      setGrant(await withManagementTimeout((signal) => server.computers.issueWorkerEnrollment(signal)));
    } catch {
      setFailed(true);
    } finally {
      setPending(false);
    }
  }

  return (
    <>
      <p className="mt-3">{t("workerInstall")}</p>
      {failed ? <p role="alert">{t("workerIssueFailed")}</p> : null}
      {!grant ? (
        <Button variant="secondary" className="mt-1" disabled={pending} onClick={() => void issue()}>
          {t("workerGenerate")}
        </Button>
      ) : (
        <div className="mt-1 flex items-center gap-2">
          <code className="min-w-0 select-all break-all">{command}</code>
          <Button
            variant="secondary"
            className="shrink-0 px-2 py-1 text-xs"
            onClick={() => {
              if (grant.expiresAt * 1000 <= Date.now()) {
                setGrant(undefined);
                return;
              }
              setCopyFailed(false);
              void copy().catch(() => setCopyFailed(true));
            }}
          >
            {copied ? t("workerCopied") : t("workerCopy")}
          </Button>
        </div>
      )}
      {copyFailed ? <p role="alert">{t("workerCopyFailed")}</p> : null}
    </>
  );
}
