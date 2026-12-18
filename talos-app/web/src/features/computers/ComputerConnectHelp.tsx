import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { createElectronAppServerClient } from "@talos/sdk-app-server/desktop";
import { getServerTalosClient } from "@/shared/api/client";
import { withManagementTimeout } from "@/shared/api/desktop-product-owner";
import { useAppStore } from "@/shared/store/app-store";
import { resolveServerBaseUrl } from "@/shared/api/server-base-url";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useCopyText } from "@/shared/hooks/useCopyText";
import { Button } from "@/shared/ui/Button";

const installer = "curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh";

// The standalone installer redeems codes only at the public management server.
function supportsWorkerEnrollment(endpoint: string | undefined) {
  return endpoint && URL.canParse(endpoint) && new URL(endpoint).href === "https://agent.talos.love/";
}

export function ComputerConnectHelp({ scope }: { scope: string }) {
  const { t } = useTranslation("computers");
  const { authStatus, controlPlaneEndpoint } = useAppStore((state) => state.connection);
  const endpoint = getDesktopBridge() ? controlPlaneEndpoint : resolveServerBaseUrl();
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
      {authStatus === "authenticated" && supportsWorkerEnrollment(endpoint) ? <WorkerEnrollment key={scope} /> : null}
    </div>
  );
}

// Keep the one-time code out of shared query caches and discard it on account changes.
function WorkerEnrollment() {
  const { t } = useTranslation("computers");
  const [grant, setGrant] = useState<{ code: string; expiresAt: number }>();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!grant) return;
    const timer = setTimeout(() => setGrant(undefined), grant.expiresAt * 1000 - Date.now());
    return () => clearTimeout(timer);
  }, [grant]);

  async function issue() {
    // The server may have invalidated the previous code even if the response is lost.
    setGrant(undefined);
    setPending(true);
    setFailed(false);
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
      <Button variant="secondary" className="mt-1" disabled={pending} onClick={() => void issue()}>
        {grant ? t("workerRegenerate") : t("workerGenerate")}
      </Button>
      {grant && <WorkerGrant grant={grant} onExpire={() => setGrant(undefined)} />}
    </>
  );
}

function WorkerGrant({ grant, onExpire }: { grant: { code: string; expiresAt: number }; onExpire: () => void }) {
  const { t } = useTranslation("computers");
  const [copyFailed, setCopyFailed] = useState(false);
  const command = `${installer} | TALOS_WORKER_CODE='${grant.code}' sh -s -- --worker`;
  const commandCopy = useCopyText(command);
  const codeCopy = useCopyText(grant.code);

  return (
    <>
      <div className="mt-2 grid min-w-0 gap-2">
        {[
          { text: command, label: t("workerCopy"), ...commandCopy },
          { text: grant.code, label: t("workerCopyCode"), ...codeCopy },
        ].map(({ text, label, copy, copied }) => (
          <div key={label} className="flex min-w-0 items-center gap-3 rounded-md bg-surface px-3 py-2">
            <code className="min-w-0 flex-1 select-all break-all text-xs">{text}</code>
            <Button
              variant="secondary"
              className="shrink-0 px-2 py-1 text-xs"
              onClick={() => {
                if (grant.expiresAt * 1000 <= Date.now()) {
                  onExpire();
                  return;
                }
                setCopyFailed(false);
                void copy().catch(() => setCopyFailed(true));
              }}
            >
              {copied ? t("workerCopied") : label}
            </Button>
          </div>
        ))}
      </div>
      {copyFailed ? <p role="alert">{t("workerCopyFailed")}</p> : null}
    </>
  );
}
