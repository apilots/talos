import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentProviderLogo } from "./AgentProviderLogo";
import { useAgentProviders } from "./queries";

export function ComputerAgentProviders({ nodeId, online }: { nodeId: string; online: boolean }) {
  const { t } = useTranslation("agents");
  const catalog = useAgentProviders(nodeId, online);
  const kernel = catalog.data?.data.find(provider => provider.kind === "kernel");
  return <section className="mt-5 space-y-2" aria-label={t("providers")}>
    <h3 className="text-xs font-medium text-muted">{t("providers")}</h3>
    <div className="space-y-1 rounded-xl border border-border px-3 py-2">
      <div className="flex min-h-9 items-center gap-3 text-xs"><AgentProviderLogo provider="kernel" /><span className="flex-1">Talos</span><span className="text-muted">{t(!online ? "offline" : catalog.isPending ? "loading" : kernel?.available ? "available" : "unavailable")}</span></div>
      {([["codex", "Codex"], ["antigravity", "Antigravity"], ["pi", "Pi"]] as const).map(([provider, name]) => <div aria-disabled="true" className="flex min-h-9 items-center gap-3 text-xs text-muted opacity-40" key={provider}><AgentProviderLogo provider={provider} /><span className="flex-1">{name}</span></div>)}
    </div>
    {catalog.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(catalog.error, t("providersFailed"))}</p> : null}
  </section>;
}
